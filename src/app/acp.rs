//! The conversation with an agent that isn't Claude Code. It answers when it
//! wants: what is asked of it is never waited for on the thread of the
//! editor.

use std::sync::Arc;
use std::time::Duration;

use super::*;
use crate::acp::link::{Link, Said};
use crate::acp::protocol::{self, About, Failure, Setting, GONE};
use crate::pictures::Picture;
use crate::state::Replay;

/// The longest an agent takes to connect or to open a conversation: some
/// start a server, load a long one, or install what they need the first time
/// (more than a minute for OpenCode).
const WAIT: Duration = Duration::from_secs(300);
const SOON: Duration = Duration::from_secs(10);
/// The pages of conversations asked for.
const PAGES: usize = 10;

fn failure(message: impl Into<String>) -> Failure {
    Failure {
        code: 0,
        message: message.into(),
    }
}

fn gone() -> Failure {
    Failure {
        code: GONE,
        message: String::new(),
    }
}

impl Ctx {
    // ── The agent ─────────────────────────────────────────────────────

    /// The agent picked, started and connected to if it isn't.
    fn link(&self) -> Result<Arc<Link>, Failure> {
        let _one = self.connecting.lock().unwrap_or_else(|e| e.into_inner());
        let (agent, home, data, number) = {
            let mut state = self.lock();
            if let Some(link) = &state.acp.link {
                return Ok(link.clone());
            }
            let Some(Agent::Acp(agent)) = state.agent().cloned() else {
                return Err(gone());
            };
            state.acp.number += 1;
            state.acp.opened.clear();
            (
                agent,
                state.home.clone(),
                state.data_dir.clone(),
                state.acp.number,
            )
        };
        let ctx = self.clone();
        // Not in the folder of the conversation: it may not be trusted yet.
        let link = Link::start(&agent, &program_folders(&home), &data, move |said| {
            ctx.heard_acp(number, said);
        });
        let link = Arc::new(link.map_err(failure)?);
        {
            let mut state = self.lock();
            if state.acp.number != number {
                return Err(gone());
            }
            state.acp.link = Some(link.clone());
        }
        let about = link
            .request("initialize", protocol::initialize(), Some(WAIT))
            .map(|v| About::read(&v))
            .and_then(|about| {
                if about.version == protocol::VERSION {
                    Ok(about)
                } else {
                    let version = about.version;
                    Err(failure(
                        t!("ai.other_version", agent = agent.name, version = version).into_owned(),
                    ))
                }
            });
        match about {
            Ok(about) => {
                let _ = link.about.set(about);
                Ok(link)
            }
            Err(e) => {
                link.end();
                let mut state = self.lock();
                if state.acp.number == number && e.code != GONE {
                    // Said by this failure: its end says nothing more.
                    state.acp.number += 1;
                    state.acp.link = None;
                }
                Err(e)
            }
        }
    }

    /// Asks the agent something that takes a login. Some want to be told at
    /// each start how the user logged in: what worked is told again, once.
    fn ask_logged(&self, link: &Link, method: &str, params: Value) -> Result<Value, Failure> {
        let answer = link.request(method, params.clone(), Some(WAIT));
        let Err(refused) = &answer else {
            return answer;
        };
        let login = {
            let state = self.lock();
            state.logins.get(&state.key()).cloned()
        };
        let Some(login) = login.filter(|_| refused.asks_login()) else {
            return answer;
        };
        match link.request("authenticate", json!({"methodId": login}), Some(WAIT)) {
            Ok(_) => link.request(method, params, Some(WAIT)),
            Err(_) => answer,
        }
    }

    /// Ends the agent: another is picked, or the editor stops.
    pub fn end_acp(&self) {
        let link = {
            let mut state = self.lock();
            state.acp.number += 1;
            state.acp.open = false;
            state.acp.link.take()
        };
        if let Some(link) = link {
            link.end();
        }
    }

    pub(super) fn reload_acp_sessions(&self) {
        let (agent, folder) = {
            let state = self.lock();
            let folder = state.folder().map(Path::to_path_buf);
            (
                state.agent().map(Agent::key),
                folder.filter(|_| !state.every_folder),
            )
        };
        let ctx = self.clone();
        std::thread::spawn(move || {
            let sessions = match ctx.acp_sessions(folder.as_deref()) {
                Ok(sessions) => sessions,
                Err(e) => {
                    // Not logged in: said when something is sent.
                    if e.code != GONE && !e.asks_login() {
                        ctx.host.error(e.message);
                    }
                    return;
                }
            };
            {
                let mut state = ctx.lock();
                if state.agent().map(Agent::key) != agent {
                    return;
                }
                state.sessions = sessions;
                // Made to know the models: nothing to take up again.
                if state.acp.unused {
                    let unused = state.chat.session.clone();
                    state.sessions.retain(|s| Some(&s.id) != unused.as_ref());
                }
            }
            ctx.draw();
        });
    }

    fn acp_sessions(&self, folder: Option<&Path>) -> Result<Vec<Session>, Failure> {
        let link = self.link()?;
        let about = link.about.get().cloned().unwrap_or_default();
        let mut found: Vec<Session> = Vec::new();
        if !about.list || !(about.load || about.resume) {
            return Ok(found);
        }
        let mut params = json!({});
        if let Some(folder) = folder {
            params["cwd"] = json!(folder);
        }
        for _ in 0..PAGES {
            let page = self.ask_logged(&link, "session/list", params.clone())?;
            let before = found.len();
            for session in protocol::sessions(&page) {
                if folder.is_none_or(|f| session.folder == f)
                    && !found.iter().any(|s| s.id == session.id)
                {
                    found.push(session);
                }
            }
            // Some give a next page without end.
            if page["nextCursor"].is_null() || found.len() == before {
                break;
            }
            params["cursor"] = page["nextCursor"].clone();
        }
        found.sort_by_key(|s| std::cmp::Reverse(s.modified));
        Ok(found)
    }

    // ── The conversation ──────────────────────────────────────────────

    /// The conversation shown, opened with the agent if it isn't.
    fn open_session(&self, generation: u64) -> Result<(Arc<Link>, String), Failure> {
        let link = self.link()?;
        let _one = self.opening.lock().unwrap_or_else(|e| e.into_inner());
        let about = link.about.get().cloned().unwrap_or_default();
        let (known, folder) = {
            let mut state = self.lock();
            if state.generation != generation {
                return Err(gone());
            }
            let known = state.chat.session.clone();
            if let (Some(id), true) = (&known, state.acp.open) {
                return Ok((link, id.clone()));
            }
            let folder = state.folder().ok_or_else(|| failure("no folder"))?;
            let folder = folder.to_path_buf();
            if known.is_some() {
                state.acp.replay = Replay::Skip;
            }
            (known, folder)
        };
        let mut params = json!({"cwd": folder, "mcpServers": []});
        let method = match &known {
            Some(_) if about.resume => "session/resume",
            Some(_) if about.load => "session/load",
            _ => "session/new",
        };
        if method != "session/new" {
            params["sessionId"] = json!(known);
        }
        let opened = self.ask_logged(&link, method, params);
        let (id, picks) = {
            let mut state = self.lock();
            if state.generation != generation {
                return Err(gone());
            }
            state.acp.replay = Replay::No;
            let opened = opened?;
            let id = match known.filter(|_| method != "session/new") {
                Some(id) => id,
                None => opened["sessionId"]
                    .as_str()
                    .ok_or_else(|| failure("no sessionId"))?
                    .to_string(),
            };
            state.acp.unused = method == "session/new";
            let new = state.acp.unused;
            self.opened(&mut state, &id, &opened, new);
            state.chat.folder = Some(folder);
            let picks = state.picked_settings();
            (id, picks)
        };
        // One taken up again keeps what it had.
        if method == "session/new" {
            let offered: Vec<String> = {
                let state = self.lock();
                state.acp.settings.iter().map(|s| s.id.clone()).collect()
            };
            for setting in offered {
                let Some(value) = picks.get(&setting) else {
                    continue;
                };
                // Read again: one changes what another offers.
                let setting = {
                    let state = self.lock();
                    let found = state.acp.settings.iter().find(|s| s.id == setting);
                    found
                        .filter(|s| s.current != *value)
                        .filter(|s| s.values.iter().any(|(v, _)| v == value))
                        .cloned()
                };
                if let Some(setting) = setting {
                    if let Err(e) = self.tell_setting(&link, &id, &setting, value) {
                        self.host.error(e.message);
                    }
                }
            }
        }
        self.draw();
        Ok((link, id))
    }

    fn opened(&self, state: &mut State, id: &str, answer: &Value, new: bool) {
        state.acp.open = true;
        state.acp.opened.insert(id.to_string());
        state.chat.session = Some(id.to_string());
        if let Some(settings) = protocol::settings(answer) {
            state.offer(settings, new);
        }
    }

    /// Opens a conversation to know what the agent offers (its models).
    pub(super) fn connect(&self) {
        let (folder, generation) = {
            let state = self.lock();
            (state.folder().map(Path::to_path_buf), state.generation)
        };
        let Some(folder) = folder else { return };
        if !self.trusts(&folder) {
            return;
        }
        self.lock().acp.connecting = Some(generation);
        self.draw();
        let ctx = self.clone();
        std::thread::spawn(move || {
            let opened = ctx.open_session(generation);
            {
                let mut state = ctx.lock();
                if state.acp.connecting == Some(generation) {
                    state.acp.connecting = None;
                }
            }
            ctx.draw();
            if let Err(e) = opened {
                ctx.failed(generation, e, None);
            }
        });
    }

    pub(super) fn send_acp(&self, message: &Message, seen: Vec<(PathBuf, Picture)>) {
        let generation = {
            let mut state = self.lock();
            state.since = Some(SystemTime::now());
            state.held.clear();
            state.chat.user(message.clone());
            state.generation
        };
        self.draw();
        let ctx = self.clone();
        let message = message.clone();
        std::thread::spawn(move || {
            let answer = ctx.open_session(generation).and_then(|(link, session)| {
                {
                    let mut state = ctx.lock();
                    if state.generation != generation {
                        return Err(gone());
                    }
                    state.acp.unused = false;
                }
                let sees = link.about.get().is_some_and(|a| a.image);
                let prompt = protocol::prompt(&message.text, &seen, sees);
                let params = json!({"sessionId": session, "prompt": prompt});
                link.request("session/prompt", params, None)
            });
            match answer {
                Ok(answer) => {
                    let why = match answer["stopReason"].as_str().unwrap_or_default() {
                        "max_tokens" => Some(t!("ai.stop_tokens")),
                        "max_turn_requests" => Some(t!("ai.stop_requests")),
                        "refusal" => Some(t!("ai.stop_refusal")),
                        _ => None,
                    };
                    ctx.turn_ended(generation, why.map(|w| w.into_owned()));
                }
                Err(e) => ctx.failed(generation, e, Some(message)),
            }
        });
    }

    fn turn_ended(&self, generation: u64, why: Option<String>) {
        let (link, asks, events) = {
            let mut state = self.lock();
            if state.generation != generation {
                return;
            }
            state.acp.stopping = false;
            (
                state.acp.link.clone(),
                std::mem::take(&mut state.acp.asks),
                state.acp.reader.close(&t!("ai.gone")),
            )
        };
        if let Some(link) = link {
            for id in asks.values() {
                let _ = link.answer(id, protocol::outcome(None));
            }
        }
        for event in events {
            self.happened(generation, event);
        }
        self.happened(
            generation,
            Event::Done {
                error: why.is_some(),
                text: why.unwrap_or_default(),
                cost: None,
                context_window: None,
            },
        );
    }

    /// Something asked of the agent failed; `message`: what was to be sent.
    fn failed(&self, generation: u64, e: Failure, message: Option<Message>) {
        // It ended: said when that is heard.
        if e.code == GONE {
            return;
        }
        if !e.asks_login() {
            self.turn_ended(generation, Some(e.message));
            return;
        }
        {
            let mut state = self.lock();
            if state.generation != generation {
                return;
            }
            let logins = state
                .acp
                .link
                .as_ref()
                .and_then(|l| l.about.get())
                .map(|a| a.logins.clone())
                .unwrap_or_default();
            state.chat.busy = false;
            state.acp.stopping = false;
            // To be sent again once logged in.
            if let Some(message) = message {
                if matches!(state.chat.entries.last(), Some(Entry::User(_))) {
                    state.chat.entries.pop();
                }
                state.queue_back();
                state.give_back(message);
            }
            state
                .chat
                .entries
                .retain(|e| !matches!(e, Entry::Login { .. }));
            state.chat.entries.push(Entry::Login {
                why: e.message,
                logins,
            });
        }
        self.draw();
    }

    pub(super) fn log_in(&self, method: &str) {
        let (generation, agent) = {
            let state = self.lock();
            (state.generation, state.key())
        };
        let params = json!({"methodId": method});
        let method = method.to_string();
        let ctx = self.clone();
        std::thread::spawn(move || {
            // As long as it takes: a page may be open in the browser.
            let answer = ctx
                .link()
                .and_then(|link| link.request("authenticate", params, None));
            match answer {
                Ok(_) => {
                    {
                        let mut state = ctx.lock();
                        state.logins.insert(agent, method);
                        state.save();
                        if state.generation != generation {
                            return;
                        }
                        state
                            .chat
                            .entries
                            .retain(|e| !matches!(e, Entry::Login { .. }));
                    }
                    ctx.host.notify(t!("ai.logged_in"));
                    ctx.draw();
                    ctx.reload_sessions();
                }
                Err(e) if e.code == GONE => {}
                Err(e) => ctx.host.error(e.message),
            }
        });
    }

    /// Asks the agent to stop; asked again, or before it began, ends it.
    pub(super) fn stop_acp(&self) {
        let (link, session, asks) = {
            let mut state = self.lock();
            if !state.acp.open || state.acp.stopping {
                // The next message takes the conversation up again.
                state.generation += 1;
                state.acp.asks.clear();
                state.chat.ended(&t!("ai.gone"), None);
                state.acp.stopping = false;
                state.acp.reader = Default::default();
                drop(state);
                self.end_acp();
                self.draw();
                return;
            }
            state.acp.stopping = true;
            state.chat.cancel_asks(&t!("ai.gone"), None);
            (
                state.acp.link.clone(),
                state.chat.session.clone(),
                std::mem::take(&mut state.acp.asks),
            )
        };
        if let Some(link) = link {
            link.notify("session/cancel", json!({"sessionId": session}));
            for id in asks.values() {
                let _ = link.answer(id, protocol::outcome(None));
            }
        }
        self.draw();
    }

    /// Another conversation begins: the agent leaves this one.
    pub(super) fn leave_acp_session(&self) {
        let (link, session, busy, unused, asks) = {
            let mut state = self.lock();
            if !state.acp.open {
                return;
            }
            (
                state.acp.link.clone(),
                state.chat.session.clone(),
                state.chat.busy,
                state.acp.unused,
                std::mem::take(&mut state.acp.asks),
            )
        };
        let Some(link) = link else { return };
        let params = json!({"sessionId": session});
        if busy {
            link.notify("session/cancel", params.clone());
        }
        for id in asks.values() {
            let _ = link.answer(id, protocol::outcome(None));
        }
        let about = link.about.get().cloned().unwrap_or_default();
        std::thread::spawn(move || {
            if about.close {
                let _ = link.request("session/close", params.clone(), Some(SOON));
            }
            // Made here, and nothing was said in it.
            if unused && about.delete {
                let _ = link.request("session/delete", params, Some(SOON));
            }
        });
    }

    /// Takes a past conversation up again: the agent says it back.
    pub(super) fn resume_acp(&self, session: Session) {
        if !self.trusts(&session.folder) {
            self.draw();
            return;
        }
        self.reset();
        let generation = {
            let mut state = self.lock();
            state.chat.session = Some(session.id.clone());
            state.chat.folder = Some(session.folder.clone());
            state.loading = true;
            state.acp.replay = Replay::Show;
            state.generation
        };
        self.draw();
        let ctx = self.clone();
        std::thread::spawn(move || {
            let answer = ctx.link().and_then(|link| {
                let about = link.about.get().cloned().unwrap_or_default();
                let method = if about.load {
                    "session/load"
                } else {
                    "session/resume"
                };
                let params = json!({"sessionId": session.id, "cwd": session.folder,
                                    "mcpServers": []});
                ctx.ask_logged(&link, method, params)
            });
            let failed = {
                let mut state = ctx.lock();
                if state.generation != generation {
                    return;
                }
                state.loading = false;
                state.acp.replay = Replay::No;
                state.acp.reader.close("");
                state.chat.settle();
                match answer {
                    Ok(answer) => {
                        ctx.opened(&mut state, &session.id, &answer, false);
                        None
                    }
                    Err(e) => {
                        // Nothing to go on with.
                        state.chat = Chat::default();
                        Some(e)
                    }
                }
            };
            if let Some(e) = failed {
                ctx.failed(generation, e, None);
            }
            ctx.draw();
            ctx.send_next();
        });
    }

    // ── What the agent offers to set ──────────────────────────────────

    fn tell_setting(
        &self,
        link: &Link,
        session: &str,
        setting: &Setting,
        value: &str,
    ) -> Result<(), Failure> {
        let answer = if setting.legacy {
            let params = json!({"sessionId": session, "modeId": value});
            link.request("session/set_mode", params, Some(WAIT))?
        } else {
            let params = json!({"sessionId": session, "configId": setting.id, "value": value});
            link.request("session/set_config_option", params, Some(WAIT))?
        };
        let mut state = self.lock();
        if state.chat.session.as_deref() != Some(session) {
            return Ok(());
        }
        match protocol::settings(&answer) {
            Some(settings) => state.offer(settings, false),
            None => {
                let set = state.acp.settings.iter_mut().find(|s| s.id == setting.id);
                if let Some(set) = set {
                    set.current = value.to_string();
                }
            }
        }
        Ok(())
    }

    /// The user picked a value.
    pub(super) fn set_acp(&self, setting: &str, label: &str) {
        let (link, session, old, value) = {
            let mut state = self.lock();
            let found = state.acp.settings.iter().find(|s| s.id == setting).cloned();
            let Some((old, value)) = found.and_then(|s| {
                let value = s.value(label)?;
                Some((s, value))
            }) else {
                return;
            };
            if old.current == value {
                return;
            }
            state.pick(setting, &value);
            state.save();
            let open = state.acp.open;
            (
                state.acp.link.clone().filter(|_| open),
                state.chat.session.clone(),
                old,
                value,
            )
        };
        self.draw();
        // No conversation yet: set when it begins.
        let (Some(link), Some(session)) = (link, session) else {
            return;
        };
        let ctx = self.clone();
        std::thread::spawn(move || {
            if let Err(e) = ctx.tell_setting(&link, &session, &old, &value) {
                // As it was: the list must not say what isn't.
                let mut state = ctx.lock();
                if state.chat.session.as_deref() == Some(session.as_str()) {
                    state.pick(&old.id, &old.current);
                    state.save();
                }
                drop(state);
                if e.code != GONE {
                    ctx.host.error(e.message);
                }
            }
            ctx.draw();
        });
    }

    // ── What the agent says ───────────────────────────────────────────

    fn heard_acp(&self, number: u64, said: Said) {
        match said {
            Said::Update { session, update } => {
                let (generation, replay, events) = {
                    let mut state = self.lock();
                    // Said as a conversation opens, before its name is known.
                    if state.acp.number == number
                        && update["sessionUpdate"] == "available_commands_update"
                    {
                        state.offers(None, Some(protocol::commands(&update)));
                        return;
                    }
                    if state.acp.number != number
                        || state.chat.session.as_deref() != Some(session.as_str())
                    {
                        return;
                    }
                    self.set_by_agent(&mut state, &update);
                    let replay = state.acp.replay;
                    let folder = state.folder().map(Path::to_path_buf).unwrap_or_default();
                    let events = if replay == Replay::Skip {
                        Vec::new()
                    } else {
                        let past = replay == Replay::Show;
                        state.acp.reader.update(&update, &folder, past)
                    };
                    (state.generation, replay, events)
                };
                if replay == Replay::Show {
                    let mut state = self.lock();
                    for event in events {
                        if let Event::UserPiece { text, picture, new } = event {
                            let kept = picture.and_then(|p| pictures::keep(&state.data_dir, &p));
                            state.chat.past_piece(&text, kept, new);
                            continue;
                        }
                        // Nothing follows from the past.
                        let _ = state.chat.apply(event, "");
                    }
                    self.stale.store(true, Ordering::Relaxed);
                    return;
                }
                for event in events {
                    self.happened(generation, event);
                }
            }
            Said::Ask { id, params } => {
                let session = params["sessionId"].as_str().unwrap_or_default();
                let (link, asked) = {
                    let mut state = self.lock();
                    if state.acp.number != number {
                        return;
                    }
                    // Of a conversation left: no. Of one the agent began by
                    // itself for this one: it waits too.
                    let left = state.chat.session.as_deref() != Some(session)
                        && state.acp.opened.contains(session);
                    let asked = (!left && !state.acp.stopping).then(|| {
                        state.requests += 1;
                        let name = format!("p{}", state.requests);
                        state.acp.asks.insert(name.clone(), id.clone());
                        let folder = state.folder().map(Path::to_path_buf).unwrap_or_default();
                        let events = state.acp.reader.ask(name, &params, &folder);
                        (state.generation, events)
                    });
                    (state.acp.link.clone(), asked)
                };
                match (asked, link) {
                    (Some((generation, events)), _) => {
                        for event in events {
                            self.happened(generation, event);
                        }
                    }
                    (None, Some(link)) => {
                        let _ = link.answer(&id, protocol::outcome(None));
                    }
                    (None, None) => {}
                }
            }
            Said::Cancelled(id) => {
                let (generation, name) = {
                    let mut state = self.lock();
                    if state.acp.number != number {
                        return;
                    }
                    let asks = &mut state.acp.asks;
                    let name = asks.iter().find(|(_, v)| **v == id).map(|(k, _)| k.clone());
                    if let Some(name) = &name {
                        asks.remove(name);
                    }
                    (state.generation, name)
                };
                if let Some(name) = name {
                    self.happened(generation, Event::AskCancelled(name));
                }
            }
            Said::Ended(errors) => {
                let alone = {
                    let mut state = self.lock();
                    if state.acp.number != number {
                        return;
                    }
                    let connected = state
                        .acp
                        .link
                        .take()
                        .is_some_and(|l| l.about.get().is_some());
                    let why = if errors.is_empty() {
                        t!("ai.stopped_alone", agent = state.who()).into_owned()
                    } else {
                        errors
                    };
                    state.acp.open = false;
                    state.acp.stopping = false;
                    state.acp.asks.clear();
                    state.acp.reader = Default::default();
                    let busy = state.chat.busy;
                    state.chat.ended(&t!("ai.gone"), busy.then(|| why.clone()));
                    state.queue_back();
                    // It could not even start: that is said.
                    (!busy && !connected).then_some(why)
                };
                if let Some(why) = alone {
                    self.host.error(why);
                }
                self.draw();
            }
        }
    }

    /// The agent changed its model or its mode by itself.
    fn set_by_agent(&self, state: &mut State, update: &Value) {
        match update["sessionUpdate"].as_str() {
            Some("config_option_update") => {
                if let Some(settings) = protocol::settings(update) {
                    state.offer(settings, false);
                    self.stale.store(true, Ordering::Relaxed);
                }
            }
            Some("current_mode_update") => {
                let mode = update["currentModeId"].as_str().unwrap_or_default();
                let set = state.acp.settings.iter_mut().find(|s| {
                    s.category == "mode" && s.values.iter().any(|(value, _)| value == mode)
                });
                if let Some(set) = set {
                    set.current = mode.to_string();
                    self.stale.store(true, Ordering::Relaxed);
                }
            }
            _ => {}
        }
    }

    /// The user answers a permission with one of the choices offered.
    pub(super) fn answer_acp(&self, name: &str, choice: &str) {
        let (link, id, choice) = {
            let mut state = self.lock();
            // Only what still waits is answered, and only the very one.
            let found = state.chat.entries.iter_mut().find_map(|e| match e {
                Entry::Ask {
                    request,
                    answer: answer @ None,
                    ..
                } if request.id == name => Some((request, answer)),
                _ => None,
            });
            let Some((request, answer)) = found else {
                return;
            };
            let Some(choice) = choice
                .parse::<usize>()
                .ok()
                .and_then(|i| request.choices.get(i))
                .cloned()
            else {
                return;
            };
            *answer = Some(ui::choice_answer(&choice, &request.choices));
            (
                state.acp.link.clone(),
                state.acp.asks.remove(name),
                choice.id,
            )
        };
        if let (Some(link), Some(id)) = (link, id) {
            if let Err(e) = link.answer(&id, protocol::outcome(Some(&choice))) {
                self.lock().chat.entries.push(Entry::Error(e));
            }
        }
        self.draw();
    }
}
