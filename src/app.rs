//! The plugin at work: the conversation with `claude` (with another agent:
//! see `acp`), what the user does, and what follows from what it says. Cheap to clone, for the threads.
//!
//! The state is never held locked while the editor is asked something nor
//! while `claude` or `git` run.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use ardoise_plugin::protocol::{Completions, UiEvent};
use ardoise_plugin::ui::{Attached, ScreenInput};
use ardoise_plugin::Host;
use rust_i18n::t;
use serde_json::{json, Value};

use crate::acp::agents;
use crate::agent::{Agent, Event, Kind, Session, ToolUse};
use crate::changes::{self, Before, Change};
use crate::chat::{Chat, Effect, Entry, Message};
use crate::claude::process::{self, Said};
use crate::claude::protocol::{self, Mode};
use crate::claude::{accounts, history};
use crate::config::{Config, CLAUDE};
use crate::process::Process;
use crate::state::{Running, State, DEFAULT};
use crate::{complete, mention, pictures, statusline, ui};

mod acp;

pub const PANEL: &str = "chat";
/// While an answer is written, the panel is drawn again at most this often.
const FRAME: Duration = Duration::from_millis(100);
/// The pieces of a past conversation read back.
const PAST: usize = 300;
/// How long the files of a folder are offered before they are listed again.
const LISTED: Duration = Duration::from_secs(10);
/// The longest `claude` takes to say what it offers.
const OFFERS: Duration = Duration::from_secs(30);

/// The files of a folder, and when they were listed.
type Listed = Option<(PathBuf, Instant, Vec<String>)>;

#[derive(Clone)]
pub struct Ctx {
    pub state: Arc<Mutex<State>>,
    pub host: Host,
    /// Something to draw at the next frame.
    stale: Arc<AtomicBool>,
    /// Numbers the runs of the status line: only the last one is kept.
    statuses: Arc<AtomicU64>,
    /// An agent is connected to once, and a conversation opened once,
    /// whoever asks.
    connecting: Arc<Mutex<()>>,
    opening: Arc<Mutex<()>>,
    files: Arc<Mutex<Listed>>,
}

impl Ctx {
    pub fn new(host: Host) -> Self {
        Ctx {
            state: Arc::default(),
            host,
            stale: Arc::default(),
            statuses: Arc::default(),
            connecting: Arc::default(),
            opening: Arc::default(),
            files: Arc::default(),
        }
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn draw(&self) {
        self.stale.store(false, Ordering::Relaxed);
        let state = self.lock();
        if state.shown {
            self.host.render(PANEL, ui::panel(&state));
        }
    }

    pub fn tick(&self) {
        let ctx = self.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(FRAME);
            if ctx.stale.load(Ordering::Relaxed) {
                ctx.draw();
            }
        });
    }

    fn confirm(&self, question: impl Into<String>) -> bool {
        self.host.confirm(question).unwrap_or(false)
    }

    // ── The lists ─────────────────────────────────────────────────────

    /// Looks for the accounts and the agents of this machine.
    pub fn find_agents(&self) {
        let (home, configs) = {
            let state = self.lock();
            (state.home.clone(), state.configs.clone())
        };
        let nothing = Config::default();
        let claude = configs.get(CLAUDE).unwrap_or(&nothing);
        let claude = accounts::detect(&home, claude);
        let others = agents::detect(&program_folders(&home), &home, &configs);
        let offered = others.iter().filter(|a| !a.off).cloned();
        let found = claude.into_iter().map(Agent::Claude);
        let mut found: Vec<Agent> = found.chain(offered.map(Agent::Acp)).collect();
        if found.is_empty() {
            // All are turned off: the chat is with someone.
            let usual = accounts::detect(&home, &nothing);
            found.extend(usual.into_iter().take(1).map(Agent::Claude));
        }
        let anew = {
            let mut state = self.lock();
            state.installed = others;
            state.found(found)
        };
        if anew {
            self.end_acp();
            {
                let mut state = self.lock();
                state.sessions.clear();
                state.no_session();
            }
            self.reload_sessions();
            self.refresh_status();
        }
    }

    /// What was changed in the settings page is kept, and the chat follows.
    /// A conversation already open stays as it is.
    pub fn keep_settings(&self) {
        self.lock().settings_keep();
        self.find_agents();
        {
            let mut state = self.lock();
            // The account picked may have another name.
            state.save();
            let none = state.chat.session.is_none() && state.acp.connecting.is_none();
            if none && state.is_acp() && !state.chat.busy && !state.loading {
                state.no_session();
            }
        }
        self.draw();
    }

    /// Lists the conversations of the account again, in the background.
    pub fn reload_sessions(&self) {
        if self.lock().is_acp() {
            self.reload_acp_sessions();
            return;
        }
        self.ask_offers();
        let wanted = {
            let state = self.lock();
            state.account().map(|a| {
                let folder = (!state.every_folder)
                    .then(|| state.folder().map(Path::to_path_buf))
                    .flatten();
                (a.dir.clone(), folder)
            })
        };
        let Some((config, folder)) = wanted else {
            return;
        };
        let ctx = self.clone();
        std::thread::spawn(move || {
            let sessions = history::list(&config, folder.as_deref());
            {
                let mut state = ctx.lock();
                // Another account was picked meanwhile.
                if state.account().is_none_or(|a| a.dir != config) {
                    return;
                }
                state.sessions = sessions;
            }
            ctx.draw();
        });
    }

    /// Asks `claude` which models and commands it has in the folder, in the
    /// background, once, and only where it is trusted. Nothing is said to it:
    /// it keeps no conversation and nothing is spent.
    fn ask_offers(&self) {
        let (account, folder, extra) = {
            let mut state = self.lock();
            let place = state
                .account()
                .cloned()
                .zip(state.folder().map(Path::to_path_buf));
            let Some((account, folder)) = place else {
                return;
            };
            let here = (account.name.clone(), folder.clone());
            if !state.trusted.contains(&folder)
                || state.running.is_some()
                || state.commands.contains_key(&here)
                || !state.asked_offers.insert(here)
            {
                return;
            }
            (account, folder, state.extra_args.clone())
        };
        let ctx = self.clone();
        std::thread::spawn(move || {
            for _ in 0..2 {
                let thinks = !ctx.lock().old_claude;
                let arguments = protocol::arguments(Mode::Ask, None, "", thinks, &extra);
                let (tell, told) = std::sync::mpsc::channel();
                let heard = move |said| {
                    let _ = tell.send(said);
                };
                let Ok(claude) = process::start(&account, &folder, &arguments, heard) else {
                    return;
                };
                let ask = protocol::control("init", json!({"subtype": "initialize"}));
                let _ = claude.send(&ask);
                let end = Instant::now() + OFFERS;
                let (models, commands) = loop {
                    let left = end.saturating_duration_since(Instant::now());
                    match told.recv_timeout(left) {
                        Ok(Said::Event(Event::Offers { models, commands })) => {
                            break (models, commands)
                        }
                        Ok(Said::Event(_)) => {}
                        Ok(Said::Ended(errors))
                            if thinks && errors.contains(protocol::THINKING) =>
                        {
                            ctx.lock().old_claude = true;
                            break (None, None);
                        }
                        Ok(Said::Ended(_)) | Err(_) => return,
                    }
                };
                drop(claude);
                if models.is_none() && commands.is_none() {
                    continue;
                }
                {
                    let mut state = ctx.lock();
                    let same = state.account().is_some_and(|a| a.name == account.name)
                        && state.folder() == Some(folder.as_path());
                    if !same {
                        // To be asked again when it is gone back to.
                        state.asked_offers.remove(&(account.name, folder));
                        return;
                    }
                    state.offers(models, commands);
                }
                ctx.draw();
                return;
            }
        });
    }

    /// What may come at the cursor of the field.
    pub fn complete(&self, text: &str, offset: usize) -> Completions {
        match complete::wanted(text, offset) {
            None => Completions::default(),
            Some((from, complete::Wanted::Command(name))) => {
                complete::commands(from, &name, self.lock().slash_commands())
            }
            Some((from, complete::Wanted::File(name))) => {
                let folder = self.lock().folder().map(Path::to_path_buf);
                let Some(folder) = folder else {
                    return Completions::default();
                };
                let mut listed = self.files.lock().unwrap_or_else(|e| e.into_inner());
                let fresh =
                    |(of, at, _): &(PathBuf, Instant, _)| *of == folder && at.elapsed() < LISTED;
                if !listed.as_ref().is_some_and(fresh) {
                    let files = complete::look(&folder);
                    *listed = Some((folder, Instant::now(), files));
                }
                let files = listed.as_ref().map(|(_, _, files)| files.as_slice());
                complete::files(from, &name, files.unwrap_or_default())
            }
        }
    }

    // ── The status line ───────────────────────────────────────────────

    /// Runs the status line of the account again, in the background.
    pub fn refresh_status(&self) {
        let wanted = {
            let state = self.lock();
            let account = state.account().cloned();
            account.and_then(|account| {
                let command = account.status_line(&state.home)?;
                let folder = state.folder()?.to_path_buf();
                let mut limits = state.limits.get(&account.name).cloned().unwrap_or_default();
                if limits == Default::default() {
                    let kept = std::fs::read_to_string(account.dir.join("widget-usage.json"));
                    limits = statusline::kept_limits(&kept.unwrap_or_default(), now());
                }
                let input = statusline::input(&state.chat, &limits, &folder);
                Some((account, command, folder, input))
            })
        };
        let asked = self.statuses.fetch_add(1, Ordering::SeqCst) + 1;
        let Some((account, command, folder, input)) = wanted else {
            let mut state = self.lock();
            state.status = None;
            state.status_printed.clear();
            return;
        };
        let ctx = self.clone();
        std::thread::spawn(move || {
            let printed = statusline::run(&account, &command, &folder, &input);
            if ctx.statuses.load(Ordering::SeqCst) != asked {
                return;
            }
            match printed {
                Ok(printed) => {
                    ctx.lock().status_printed = printed;
                    ctx.show_status();
                }
                Err(e) => ctx.host.log(format!("status line: {e}")),
            }
        });
    }

    fn show_status(&self) {
        {
            let mut state = self.lock();
            let cols = if state.status_cols == 0 {
                56
            } else {
                state.status_cols
            };
            state.status = (!state.status_printed.trim().is_empty())
                .then(|| statusline::screen(&state.status_printed, cols));
        }
        self.draw();
    }

    // ── The conversation ──────────────────────────────────────────────

    /// Leaves the conversation: another one begins, with nothing of it.
    pub fn reset(&self) {
        self.leave_acp_session();
        let (old, marked) = {
            let mut state = self.lock();
            state.generation += 1;
            let old = state.running.take();
            let marked: Vec<PathBuf> = state.changes.files.keys().cloned().collect();
            state.changes = Default::default();
            state.held.clear();
            state.chat = Chat::default();
            state.mode = state.picked_mode;
            state.sessions_open = false;
            state.loading = false;
            state.queue_back();
            state.no_session();
            (old, marked)
        };
        // Outside of the lock: ending `claude` takes a moment.
        drop(old);
        for path in marked {
            self.host.clear_base(path);
        }
    }

    /// The folder of the next conversations. One begun stays in its folder:
    /// another begins in the one picked.
    fn pick_folder(&self, folder: PathBuf) {
        let (same, begun) = {
            let state = self.lock();
            (
                state.folder() == Some(folder.as_path()),
                state.chat.session.is_some() || !state.chat.entries.is_empty(),
            )
        };
        if same {
            self.draw();
            return;
        }
        if begun {
            if !self.confirm(t!("ai.confirm_folder", folder = folder.display())) {
                self.draw();
                return;
            }
            self.reset();
        }
        self.lock().chosen = Some(folder);
        self.draw();
        self.reload_sessions();
        self.refresh_status();
    }

    /// Whether the conversation may be left (a turn running is stopped).
    fn may_leave(&self) -> bool {
        let (busy, who) = {
            let state = self.lock();
            (state.chat.busy, state.who())
        };
        !busy || self.confirm(t!("ai.confirm_leave", agent = who))
    }

    pub fn new_conversation(&self) {
        if !self.may_leave() {
            self.draw();
            return;
        }
        self.reset();
        // Its account may have been changed meanwhile.
        self.find_agents();
        self.draw();
        self.reload_sessions();
        self.refresh_status();
    }

    /// Takes a past conversation up again: read now, continued at the next
    /// message.
    fn resume(&self, session: Session) {
        let Some(file) = session.file.clone() else {
            self.resume_acp(session);
            return;
        };
        self.reset();
        let generation = {
            let mut state = self.lock();
            state.chat.session = Some(session.id.clone());
            state.chat.folder = Some(session.folder.clone());
            state.loading = true;
            state.generation
        };
        self.draw();
        let ctx = self.clone();
        std::thread::spawn(move || {
            let past = history::transcript(&file, PAST);
            {
                let mut state = ctx.lock();
                if state.generation != generation {
                    return;
                }
                state.loading = false;
                match past {
                    Ok((past, model)) => {
                        let data_dir = state.data_dir.clone();
                        state.chat.restore(past, &data_dir);
                        state.chat.model = model.unwrap_or_default();
                    }
                    Err(e) => state.chat.entries.push(Entry::Error(e)),
                }
            }
            ctx.draw();
            ctx.refresh_status();
            ctx.send_next();
        });
    }

    /// Claude Code, and others, run the settings and the hooks of a folder
    /// without asking when they are driven: the user says first they trust
    /// it.
    fn trusts(&self, folder: &Path) -> bool {
        let who = {
            let state = self.lock();
            if state.trusted.contains(folder) {
                return true;
            }
            state.who()
        };
        if !self.confirm(t!(
            "ai.confirm_trust",
            folder = folder.display(),
            agent = who
        )) {
            return false;
        }
        let mut state = self.lock();
        state.trusted.insert(folder.to_path_buf());
        state.save();
        true
    }

    /// The `claude` of the conversation, started if it isn't.
    fn claude(&self) -> Result<Arc<Process>, String> {
        // Locked until it is known: one that ends at once is heard after.
        let mut state = self.lock();
        if let Some(running) = &state.running {
            return Ok(running.claude.clone());
        }
        let account = state.account().cloned().ok_or("no account")?;
        let folder = state.folder().ok_or("no folder")?.to_path_buf();
        state.generation += 1;
        let (mode, generation) = (state.mode, state.generation);
        let resume = state.chat.session.clone();
        // A conversation taken up again keeps its own model.
        let own = Some(&state.chat.model).filter(|m| resume.is_some() && !m.is_empty());
        let picked = state.chat.picked_model.as_ref();
        let arguments = protocol::arguments(
            mode,
            resume.as_deref(),
            picked.or(own).unwrap_or(&state.model),
            !state.old_claude,
            &state.extra_args,
        );
        let ctx = self.clone();
        let heard = move |said| ctx.heard(generation, said);
        let claude = Arc::new(process::start(&account, &folder, &arguments, heard)?);
        state.chat.folder = Some(folder);
        state.running = Some(Running {
            claude: claude.clone(),
            started: mode,
        });
        drop(state);
        // If it can't hear it, the message says so.
        let _ = claude.send(&protocol::control("init", json!({"subtype": "initialize"})));
        Ok(claude)
    }

    /// Says something to the assistant, or keeps it until it is done.
    pub fn send(&self, message: Message) {
        if message.is_empty() {
            return;
        }
        self.lock().queue.push(message);
        self.send_next();
        self.draw();
    }

    /// What waits is said, when nothing else is.
    pub(super) fn send_next(&self) {
        let message = {
            let mut state = self.lock();
            if state.sending || state.chat.busy || state.loading || state.queue.is_empty() {
                return;
            }
            state.sending = true;
            state.queue.remove(0)
        };
        // The user may be asked something first, and `claude` started.
        let ctx = self.clone();
        std::thread::spawn(move || ctx.deliver(message));
    }

    fn deliver(&self, message: Message) {
        let failed = self.say(&message).err();
        {
            let mut state = self.lock();
            state.sending = false;
            if let Some(why) = failed {
                state.queue_back();
                state.give_back(message);
                if let Some(why) = why {
                    state.chat.entries.push(Entry::Error(why));
                }
            }
        }
        self.draw();
        // It may be answered already.
        self.send_next();
    }

    /// Why it can't be said, unless the user knows.
    fn say(&self, message: &Message) -> Result<(), Option<String>> {
        let folder = self.lock().folder().map(Path::to_path_buf).ok_or(None)?;
        if !folder.is_dir() {
            let gone = t!("ai.folder_gone", folder = folder.display());
            return Err(Some(gone.into_owned()));
        }
        let mut seen = Vec::new();
        for path in &message.pictures {
            seen.push((path.clone(), pictures::read(path).map_err(Some)?));
        }
        if !self.trusts(&folder) {
            return Err(None);
        }
        if self.lock().is_acp() {
            self.send_acp(message, seen);
            return Ok(());
        }
        {
            let mut state = self.lock();
            state.since = Some(SystemTime::now());
            state.held.clear();
            state.chat.user(message.clone());
        }
        self.draw();
        let claude = self.claude().map_err(|e| {
            let mut state = self.lock();
            state.chat.entries.pop();
            state.chat.busy = false;
            Some(e)
        })?;
        let seen: Vec<_> = seen.into_iter().map(|(_, picture)| picture).collect();
        if let Err(e) = claude.send(&protocol::user_message(&message.text, &seen)) {
            // It ended: why is heard in a moment.
            let is_there = || {
                let state = self.lock();
                let running = state.running.as_ref();
                running.is_some_and(|r| Arc::ptr_eq(&r.claude, &claude))
            };
            let end = Instant::now() + Duration::from_secs(5);
            while is_there() {
                if Instant::now() < end {
                    std::thread::sleep(FRAME);
                    continue;
                }
                let old = {
                    let mut state = self.lock();
                    state.chat.ended(&t!("ai.gone"), Some(e));
                    state.queue_back();
                    state.generation += 1;
                    state.running.take()
                };
                drop(old);
                break;
            }
        }
        Ok(())
    }

    /// Files given to the assistant: it sees the pictures, the others are
    /// named.
    pub fn attach(&self, files: Vec<PathBuf>) {
        for path in files {
            if pictures::is_picture(&path) {
                let size = std::fs::metadata(&path).map_or(0, |m| m.len());
                if size > pictures::MOST {
                    let most = pictures::MOST / (1024 * 1024);
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    self.host
                        .error(t!("ai.picture_too_big", file = name, most = most));
                    continue;
                }
                let mut state = self.lock();
                if !state.attached.contains(&path) {
                    state.attached.push(path);
                }
            } else {
                let mut state = self.lock();
                let name = mention::mention(&path, state.folder(), None);
                state.draft = mention::added(&state.draft, &name);
            }
        }
        self.draw();
    }

    /// The user picked a model of Claude Code, by its name: for this
    /// conversation and the next ones.
    fn set_model(&self, label: &str) {
        let value = {
            let mut state = self.lock();
            let (models, old) = state.claude_models();
            let value = models.into_iter().find(|(_, l)| l == label).map(|(v, _)| v);
            let Some(value) = value.filter(|v| *v != old) else {
                return;
            };
            if state.running.is_some() || state.chat.session.is_some() {
                state.chat.picked_model = Some(value.clone());
            }
            state.model = if value == DEFAULT {
                String::new()
            } else {
                value.clone()
            };
            state.draft_model = state.model.clone();
            state.save();
            value
        };
        self.control(json!({"subtype": "set_model", "model": value}));
        self.draw();
    }

    fn control(&self, request: Value) {
        let (claude, number) = {
            let mut state = self.lock();
            state.requests += 1;
            (
                state.running.as_ref().map(|r| r.claude.clone()),
                state.requests,
            )
        };
        if let Some(claude) = claude {
            let _ = claude.send(&protocol::control(&format!("ardoise-{number}"), request));
        }
    }

    pub fn stop(&self) {
        let (busy, acp) = {
            let mut state = self.lock();
            // Not said after all. What is sent from now on will be.
            state.queue_back();
            (state.chat.busy, state.is_acp())
        };
        match (busy, acp) {
            (false, _) => {}
            (true, true) => self.stop_acp(),
            (true, false) => self.stop_claude(),
        }
    }

    /// Asks `claude` to stop; asked again, it is ended.
    fn stop_claude(&self) {
        let ended = {
            let mut state = self.lock();
            if std::mem::replace(&mut state.chat.stopping, true) {
                // The next message takes the conversation up again.
                state.generation += 1;
                state.chat.ended(&t!("ai.gone"), None);
                Some(state.running.take())
            } else {
                None
            }
        };
        if ended.is_none() {
            self.control(json!({"subtype": "interrupt"}));
        }
        drop(ended);
        self.draw();
    }

    /// The user picked a mode.
    fn set_mode(&self, mode: Mode) {
        let (old, restart, busy) = {
            let state = self.lock();
            let restart = state
                .running
                .as_ref()
                .is_some_and(|r| (r.started == Mode::Bypass) != (mode == Mode::Bypass));
            (state.mode, restart, state.chat.busy)
        };
        if mode == old {
            // That of the conversation only until now.
            let mut state = self.lock();
            state.picked_mode = mode;
            state.save();
            return;
        }
        if restart && busy {
            self.host.error(t!("ai.stop_first"));
            self.draw();
            return;
        }
        if mode == Mode::Bypass && !self.confirm(t!("ai.confirm_bypass")) {
            self.draw();
            return;
        }
        let ended = {
            let mut state = self.lock();
            state.mode = mode;
            state.picked_mode = mode;
            state.save();
            if restart {
                // The next message takes the conversation up again.
                state.generation += 1;
                state.running.take()
            } else {
                None
            }
        };
        drop(ended);
        if !restart {
            self.control(json!({"subtype": "set_permission_mode", "mode": mode.name()}));
        }
        self.draw();
    }

    // ── What claude says ──────────────────────────────────────────────

    fn heard(&self, generation: u64, said: Said) {
        match said {
            Said::Ended(errors) => {
                let old = {
                    let mut state = self.lock();
                    if state.generation != generation {
                        return;
                    }
                    // It does not know an argument: started again without it.
                    if errors.contains(protocol::THINKING) && !state.old_claude {
                        state.old_claude = true;
                        let last = state.chat.entries.pop();
                        state.chat.busy = false;
                        if let Some(Entry::User(message)) = last {
                            state.queue.insert(0, message);
                        } else {
                            state.chat.entries.extend(last);
                        }
                        let old = state.running.take();
                        drop(state);
                        drop(old);
                        self.send_next();
                        return;
                    }
                    // Ended on its own: while it worked, that is a failure.
                    let why = state.chat.busy.then(|| {
                        if errors.is_empty() {
                            t!("ai.stopped_alone", agent = state.who()).into_owned()
                        } else {
                            errors
                        }
                    });
                    state.chat.ended(&t!("ai.gone"), why);
                    state.queue_back();
                    state.running.take()
                };
                drop(old);
                self.draw();
            }
            Said::Event(Event::Unknown(id)) => {
                let claude = {
                    let state = self.lock();
                    let running = state.running.as_ref();
                    running
                        .filter(|_| state.generation == generation)
                        .map(|r| r.claude.clone())
                };
                if let Some(claude) = claude {
                    let _ = claude.send(&protocol::unsupported(&id));
                }
            }
            Said::Event(event) => self.happened(generation, event),
        }
    }

    /// Something said in the conversation, and what follows from it.
    fn happened(&self, generation: u64, event: Event) {
        // Read now, before they are written (when the plugin hears of a
        // command before it runs).
        match &event {
            Event::Said { tools, .. } => self.hold(tools),
            Event::Tool(tool) => self.hold(std::slice::from_ref(tool)),
            _ => {}
        }
        let piece = matches!(event, Event::Delta(_) | Event::Thinking(_));
        let effects = {
            let mut state = self.lock();
            if state.generation != generation {
                return;
            }
            state.chat.apply(event, &t!("ai.gone"))
        };
        if piece {
            self.stale.store(true, Ordering::Relaxed);
        } else {
            self.draw();
        }
        for effect in effects {
            self.follow_up(generation, effect);
        }
    }

    fn follow_up(&self, generation: u64, effect: Effect) {
        match effect {
            Effect::ToolDone { tool, data, diffs } => {
                if tool.kind == Kind::Write || !diffs.is_empty() {
                    let changes = {
                        let mut state = self.lock();
                        // What it wrote is said: not looked for again.
                        state.since = Some(SystemTime::now());
                        if diffs.is_empty() {
                            state.changes.tool_done(&tool, &data).into_iter().collect()
                        } else {
                            state.changes.diffs_done(&diffs)
                        }
                    };
                    // The first stays in front, as for a command.
                    for change in changes.iter().take(3).rev() {
                        self.show_change(change);
                    }
                }
            }
            Effect::CommandEnded(id) => self.look_for_changes(generation, &id),
            Effect::Waiting => {
                let (shown, who) = {
                    let state = self.lock();
                    (state.shown, state.who())
                };
                if !shown {
                    self.host.show_panel(PANEL);
                }
                self.host.notify(t!("ai.waiting_for_you", agent = who));
            }
            Effect::Limits(limits) => {
                {
                    let mut state = self.lock();
                    if let Some(name) = state.account().map(|a| a.name.clone()) {
                        state.limits.insert(name, limits);
                        if let Ok(json) = serde_json::to_string(&state.limits) {
                            let _ = std::fs::write(state.data_dir.join("limits.json"), json);
                        }
                    }
                }
                self.refresh_status();
            }
            Effect::ModeChanged(mode) => {
                self.lock().mode = mode;
                self.draw();
            }
            Effect::Offers { models, commands } => {
                self.lock().offers(models, commands);
                self.draw();
            }
            Effect::TurnEnded { failed } => {
                if failed {
                    self.lock().queue_back();
                    self.draw();
                } else {
                    self.send_next();
                }
                self.reload_sessions();
                self.refresh_status();
            }
        }
    }

    /// Keeps what the files named by the commands hold.
    fn hold(&self, tools: &[ToolUse]) {
        let (folder, home) = {
            let state = self.lock();
            (state.folder().map(Path::to_path_buf), state.home.clone())
        };
        let Some(folder) = folder else { return };
        for tool in tools.iter().filter(|t| t.kind == Kind::Command) {
            let Some(command) = tool.command() else {
                continue;
            };
            // Said again: what was read first is what was there before.
            if self.lock().held.contains_key(&tool.id) {
                continue;
            }
            let held = changes::snapshot(changes::named(&command, &folder, &home));
            self.lock().held.insert(tool.id.clone(), held);
        }
    }

    /// What a command changed.
    fn look_for_changes(&self, generation: u64, id: &str) {
        let (folder, since, held) = {
            let mut state = self.lock();
            (
                state.folder().map(Path::to_path_buf),
                state.since,
                state.held.remove(id).unwrap_or_default(),
            )
        };
        let (Some(folder), Some(since)) = (folder, since) else {
            return;
        };
        let now = SystemTime::now();
        let written = changes::written_since(&folder, since);
        let found: Vec<Change> = {
            let mut state = self.lock();
            if state.generation != generation {
                return;
            }
            state.since = Some(now);
            state.changes.command_done(held, written)
        };
        if found.is_empty() {
            return;
        }
        self.draw();
        // A command may write many files: the first ones are shown, those it
        // named first. The last opened stays in front: the first of them.
        for change in found.iter().take(3).rev() {
            self.show_change(change);
        }
    }

    /// Marks what changed in a file, and opens it if the user follows.
    fn show_change(&self, change: &Change) {
        if !changes::openable(&change.path) {
            return;
        }
        let (before, follow) = {
            let state = self.lock();
            (state.changes.files.get(&change.path).cloned(), state.follow)
        };
        match before {
            Some(Before::Text(text)) => self.host.set_base(&change.path, Some(text)),
            Some(Before::New) => self.host.set_base(&change.path, None),
            _ => {}
        }
        if follow {
            if let Err(e) = self.host.open_file(&change.path, Some(change.line)) {
                self.host.log(format!("open: {}", e.message));
            }
        }
        self.draw();
    }

    // ── What the user does ────────────────────────────────────────────

    /// An answer to a permission, a question or a plan.
    fn answer(&self, id: &str, verb: &str, rest: &[&str], value: Option<&str>) {
        let number = |i: usize| rest.get(i).and_then(|n| n.parse::<usize>().ok());
        // `then`: a mode to ask Claude for once it has the answer.
        let (message, claude, then) = {
            let mut state = self.lock();
            let claude = state.running.as_ref().map(|r| r.claude.clone());
            let mut new_mode = None;
            let mut shown_mode = None;
            // Only what still waits is answered, and only the very one.
            let Some(Entry::Ask {
                request,
                answers,
                why,
                answer,
            }) = state.chat.entries.iter_mut().find(
                |e| matches!(e, Entry::Ask { request, answer: None, .. } if request.id == id),
            )
            else {
                return;
            };
            let message = match verb {
                "why" => {
                    *why = value.unwrap_or_default().to_string();
                    None
                }
                "pick" => {
                    if let (Some(q), Some(o)) = (number(0), number(1)) {
                        let multi = request.tool.input["questions"][q]["multiSelect"] == true;
                        let picked = answers.picked.entry(q).or_default();
                        if !picked.remove(&o) {
                            if !multi {
                                picked.clear();
                            }
                            picked.insert(o);
                        }
                    }
                    None
                }
                "own" => {
                    if let Some(q) = number(0) {
                        answers.own.insert(q, value.unwrap_or_default().to_string());
                    }
                    None
                }
                "submit" => {
                    let input = answered(&request.tool.input, answers);
                    *answer = Some(t!("ai.answered").into_owned());
                    Some(protocol::allow(id, &input, Vec::new()))
                }
                "allow" | "plan_edits" => {
                    *answer = Some(t!("ai.allowed").into_owned());
                    if verb == "plan_edits" {
                        new_mode = Some(Mode::AcceptEdits);
                    }
                    Some(protocol::allow(id, &request.tool.input, Vec::new()))
                }
                "always" => {
                    let Some(rule) = number(0).and_then(|i| request.suggestions.get(i)).cloned()
                    else {
                        return;
                    };
                    *answer = Some(ui::rule_label(&rule));
                    // A rule that changes the mode: the list says so.
                    if rule["type"] == "setMode" {
                        shown_mode = rule["mode"].as_str().and_then(Mode::from_name);
                    }
                    Some(protocol::allow(id, &request.tool.input, vec![rule]))
                }
                "deny" => {
                    let reason = why.trim();
                    let said = if reason.is_empty() {
                        "The user refused. Do not try it again another way.".to_string()
                    } else {
                        format!("The user refused: {reason}")
                    };
                    *answer = Some(t!("ai.denied").into_owned());
                    Some(protocol::deny(id, &said))
                }
                _ => return,
            };
            if let Some(mode) = shown_mode {
                state.mode = mode;
            }
            (message, claude, new_mode)
        };
        if let (Some(message), Some(claude)) = (message, claude) {
            if let Err(e) = claude.send(&message) {
                self.lock().chat.entries.push(Entry::Error(e));
            }
        }
        if let Some(mode) = then {
            self.lock().mode = mode;
            self.control(json!({"subtype": "set_permission_mode", "mode": mode.name()}));
        }
        self.draw();
    }

    /// Shows what an edit that waits would change.
    fn see_asked(&self, id: &str) {
        let request = self.lock().chat.entries.iter().find_map(|e| match e {
            Entry::Ask { request, .. } if request.id == id => Some(request.clone()),
            _ => None,
        });
        let Some(request) = request else { return };
        let previews = changes::previews(&request);
        if previews.is_empty() {
            self.host.error(t!("ai.no_preview"));
        }
        for (path, before, after) in previews {
            let name = path.display().to_string();
            if let Err(e) = self.host.open_diff(
                (format!("{name} — {}", t!("ai.now")), before),
                (format!("{name} — {}", t!("ai.proposed")), after),
            ) {
                self.host.error(e.message);
            }
        }
    }

    fn changed_at(&self, index: &str) -> Option<(PathBuf, Before)> {
        let index: usize = index.parse().ok()?;
        self.lock()
            .changes
            .files
            .iter()
            .nth(index)
            .map(|(p, b)| (p.clone(), b.clone()))
    }

    pub fn ui_event(&self, event: &UiEvent) {
        let action = event.action.as_str();
        let value = event.text();
        // Picked from the menu of a message, as from the list.
        let (action, value) = match action.strip_prefix("account|") {
            Some(label) => ("account", Some(label)),
            None => (action, value),
        };
        if let Some(rest) = action.strip_prefix("ask|") {
            let mut parts = rest.split('|');
            let (Some(id), Some(verb)) = (parts.next(), parts.next()) else {
                return;
            };
            let rest: Vec<&str> = parts.collect();
            match verb {
                "diff" => self.see_asked(id),
                "choose" => self.answer_acp(id, rest.first().copied().unwrap_or_default()),
                _ => self.answer(id, verb, &rest, value),
            }
            return;
        }
        if let Some(folder) = action.strip_prefix("folder|") {
            let folders = self.lock().folders();
            let offered = |f: &Path| f.display().to_string() == folder;
            if let Some((_, folder)) = folders.into_iter().find(|(_, f)| offered(f)) {
                self.pick_folder(folder);
            }
            return;
        }
        if let Some(index) = action.strip_prefix("suggest|") {
            let key = index
                .parse()
                .ok()
                .and_then(|i: usize| ui::SUGGESTIONS.get(i));
            if let Some(key) = key {
                // What is being typed is not what is sent: it stays.
                self.send(t!(*key).as_ref().into());
            }
            return;
        }
        if let Some(first) = action.strip_prefix("group|") {
            if let Ok(first) = first.parse() {
                let mut state = self.lock();
                if !state.chat.open.remove(&first) {
                    state.chat.open.insert(first);
                }
            }
            self.draw();
            return;
        }
        if let Some(id) = action.strip_prefix("output|") {
            {
                let mut state = self.lock();
                if !state.chat.outputs.remove(id) {
                    state.chat.outputs.insert(id.to_string());
                }
            }
            self.draw();
            return;
        }
        if let Some((what, index)) = action
            .split_once('|')
            .filter(|(what, _)| matches!(*what, "attached.drop" | "queue.drop" | "queue.edit"))
        {
            if let Ok(index) = index.parse::<usize>() {
                let mut state = self.lock();
                if what == "attached.drop" {
                    if index < state.attached.len() {
                        state.attached.remove(index);
                    }
                } else if index < state.queue.len() {
                    let message = state.queue.remove(index);
                    if what == "queue.edit" {
                        state.give_back(message);
                    }
                }
            }
            self.draw();
            return;
        }
        if let Some(setting) = action.strip_prefix("setting|") {
            self.set_acp(setting, value.unwrap_or_default());
            return;
        }
        if let Some(login) = action.strip_prefix("login|") {
            self.log_in(login);
            return;
        }
        if let Some(index) = action.strip_prefix("open:") {
            if let Some((path, _)) = self.changed_at(index) {
                if let Err(e) = self.host.open_file(path, None) {
                    self.host.error(e.message);
                }
            }
            return;
        }
        if let Some(index) = action.strip_prefix("diff:") {
            if let Some((path, before)) = self.changed_at(index) {
                let before = match before {
                    Before::Text(text) => text,
                    Before::New => String::new(),
                    Before::Unknown => return,
                };
                let now = std::fs::read_to_string(&path).unwrap_or_default();
                let name = path.display().to_string();
                let who = self.lock().who();
                if let Err(e) = self.host.open_diff(
                    (format!("{name} — {}", t!("ai.before", agent = who)), before),
                    (format!("{name} — {}", t!("ai.now")), now),
                ) {
                    self.host.error(e.message);
                }
            }
            return;
        }
        if let Some(index) = action.strip_prefix("copy:") {
            let said =
                index
                    .parse::<usize>()
                    .ok()
                    .and_then(|i| match self.lock().chat.entries.get(i) {
                        Some(Entry::Answer { text, .. }) => Some(text.clone()),
                        _ => None,
                    });
            if let Some(said) = said {
                self.host.copy(said);
                self.host.notify(t!("ai.answer_copied"));
            }
            return;
        }
        match action {
            // Typed: kept, drawn again only when the field has to grow.
            "prompt" => {
                let grown = {
                    let mut state = self.lock();
                    let before = ui::field_lines(&state);
                    state.draft = value.unwrap_or_default().to_string();
                    ui::field_lines(&state) != before
                };
                if grown {
                    self.draw();
                }
            }
            "send" => {
                let message = match value {
                    // Enter gives the text; the button sends what is kept.
                    Some(text) => text.to_string(),
                    None => self.lock().draft.clone(),
                };
                // The editor replaces the text of a field only when the
                // plugin changes what it drew: what was typed is drawn
                // first, so that emptying it is a change.
                self.lock().draft.clone_from(&message);
                self.draw();
                let message = {
                    let mut state = self.lock();
                    let draft = std::mem::take(&mut state.draft);
                    Message {
                        pictures: std::mem::take(&mut state.attached),
                        ..draft.as_str().into()
                    }
                };
                if message.is_empty() {
                    self.draw();
                }
                self.send(message);
            }
            "attach" => {
                if let Some(given) = Attached::from_event(event) {
                    self.attach(given.files);
                }
            }
            "add" => match self.host.pick_file(t!("ai.add_file"), &[]) {
                Ok(Some(path)) => self.attach(vec![path]),
                _ => self.draw(),
            },
            "height" => {
                {
                    let mut state = self.lock();
                    let height = event.value.as_ref().and_then(Value::as_f64);
                    state.field_height = height.map(|h| h as f32);
                    state.save();
                }
                self.draw();
            }
            "model" => self.set_model(value.unwrap_or_default()),
            "todos" => {
                {
                    let mut state = self.lock();
                    let shown = ui::todos_shown(&state);
                    state.chat.todos_open = Some(!shown);
                }
                self.draw();
            }
            "stop" => self.stop(),
            "new" => self.new_conversation(),
            "connect" => self.connect(),
            "reload" => {
                self.find_agents();
                self.reload_sessions();
                self.refresh_status();
            }
            "follow" => {
                {
                    let mut state = self.lock();
                    state.follow = event.checked().unwrap_or(!state.follow);
                    state.save();
                }
                self.draw();
            }
            "every" => {
                {
                    let mut state = self.lock();
                    state.every_folder = value == Some("all");
                    state.save();
                }
                self.draw();
                self.reload_sessions();
            }
            "login.copy" => {
                let command = ui::login_command(&self.lock());
                if let Some(command) = command {
                    self.host.copy(command);
                    self.host.notify(t!("ai.copied"));
                }
            }
            "browse" => {
                let who = self.lock().who();
                let picked = self
                    .host
                    .pick_folder(t!("ai.folder_pick", agent = who))
                    .ok()
                    .flatten()
                    .filter(|f| f.is_dir());
                match picked {
                    Some(folder) => self.pick_folder(folder),
                    None => self.draw(),
                }
            }
            "sessions" => {
                {
                    let mut state = self.lock();
                    state.sessions_open = !state.sessions_open;
                }
                self.draw();
            }
            "account" => {
                let wanted = {
                    let state = self.lock();
                    state
                        .agents
                        .iter()
                        .position(|a| Some(a.label().as_str()) == value)
                        .filter(|i| *i != state.picked)
                };
                let Some(index) = wanted else { return };
                // A conversation belongs to its account.
                if !self.may_leave() {
                    self.draw();
                    return;
                }
                self.reset();
                self.end_acp();
                {
                    let mut state = self.lock();
                    state.picked = index;
                    state.sessions.clear();
                    state.no_session();
                    state.save();
                }
                self.draw();
                self.reload_sessions();
                self.refresh_status();
            }
            "mode" => {
                let mode = Mode::ALL
                    .into_iter()
                    .find(|m| value == Some(t!(m.key()).as_ref()));
                if let Some(mode) = mode {
                    self.set_mode(mode);
                }
            }
            "session" => {
                let session = {
                    let mut state = self.lock();
                    state.sessions_open = false;
                    state
                        .sessions
                        .iter()
                        .find(|s| Some(s.id.as_str()) == value)
                        .filter(|s| state.chat.session.as_deref() != Some(s.id.as_str()))
                        .cloned()
                };
                match session {
                    Some(session) if self.may_leave() => self.resume(session),
                    _ => self.draw(),
                }
            }
            "changes.toggle" => {
                {
                    let mut state = self.lock();
                    state.changes_open = !state.changes_open;
                }
                self.draw();
            }
            // The size the status line has.
            "status" => {
                if let Some(ScreenInput::Resize { cols, .. }) = ScreenInput::from_event(event) {
                    let changed = {
                        let mut state = self.lock();
                        std::mem::replace(&mut state.status_cols, cols) != cols
                    };
                    if changed {
                        self.show_status();
                    }
                }
            }
            _ => {}
        }
    }
}

/// The input of a question with the answers in it, as Claude Code reads
/// them: by question, the labels picked and the user's own words.
fn answered(input: &Value, answers: &crate::chat::Answers) -> Value {
    let mut result = input.clone();
    let mut given = serde_json::Map::new();
    for (q, question) in input["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let mut parts: Vec<String> = answers
            .picked
            .get(&q)
            .into_iter()
            .flatten()
            .filter_map(|o| question["options"][*o]["label"].as_str())
            .map(str::to_string)
            .collect();
        if let Some(own) = answers.own.get(&q).filter(|o| !o.trim().is_empty()) {
            // Words of one's own take the place of a single choice.
            if question["multiSelect"] != true {
                parts.clear();
            }
            parts.push(own.trim().to_string());
        }
        let name = question["question"].as_str().unwrap_or_default();
        given.insert(name.to_string(), Value::String(parts.join(", ")));
    }
    result["answers"] = Value::Object(given);
    result
}

/// Where the programs of the agents are.
fn program_folders(home: &Path) -> Vec<PathBuf> {
    agents::folders(home, &std::env::var("PATH").unwrap_or_default())
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::Answers;

    #[test]
    fn the_answers_go_back_by_question() {
        let input = json!({"questions": [
            {"question": "A?", "options": [{"label": "x"}, {"label": "y"}]},
            {"question": "B?", "multiSelect": true, "options": [{"label": "1"}, {"label": "2"}]}]});
        let mut answers = Answers::default();
        answers.picked.entry(0).or_default().insert(1);
        answers.picked.entry(1).or_default().extend([0, 1]);
        answers.own.insert(1, " three ".into());
        let result = answered(&input, &answers);
        assert_eq!(result["answers"], json!({"A?": "y", "B?": "1, 2, three"}));
        assert_eq!(result["questions"], input["questions"]);
        answers.own.insert(0, "mine".into());
        assert_eq!(answered(&input, &answers)["answers"]["A?"], "mine");
    }
}
