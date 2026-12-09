//! What the plugin holds: the accounts, the conversation and the choices.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use rust_i18n::t;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::acp::agents::{self, AcpAgent};
use crate::acp::link::Link;
use crate::acp::protocol::{Reader, Setting};
use crate::agent::{Agent, Limits, Model, Session, Slash};
use crate::changes::{Changes, Snapshot};
use crate::chat::{Chat, Message};
use crate::claude::accounts::Account;
use crate::claude::protocol::Mode;
use crate::config::{Config, Configs};
use crate::process::Process;

/// The model Claude Code chooses, as it is asked for.
pub const DEFAULT: &str = "default";

/// The choices kept from one run to the next.
#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub account: String,
    pub mode: String,
    pub follow: bool,
    pub every_folder: bool,
    /// The folders the user said Claude Code may work in.
    pub trusted: BTreeSet<PathBuf>,
    /// The model of new conversations: an alias (`opus`, `sonnet`, `haiku`)
    /// or an id; empty is the one Claude Code chooses.
    pub model: String,
    /// More arguments for `claude`, typed on one line.
    pub extra_args: String,
    /// What is picked for the conversations of each other agent.
    pub picks: Picks,
    /// By agent: the way to log in that worked, asked again when it starts.
    pub logins: BTreeMap<String, String>,
    /// What the settings page says of each AI.
    pub agents: Configs,
    /// The height the user gave the field (none: that of its text).
    pub field_height: Option<f32>,
}

/// By agent, by setting it offers: the value picked.
pub type Picks = BTreeMap<String, BTreeMap<String, String>>;

impl Default for Settings {
    fn default() -> Self {
        Settings {
            account: String::new(),
            mode: Mode::Ask.name().into(),
            follow: true,
            every_folder: false,
            trusted: BTreeSet::new(),
            model: String::new(),
            extra_args: String::new(),
            picks: Picks::new(),
            logins: BTreeMap::new(),
            agents: Configs::new(),
            field_height: None,
        }
    }
}

/// The `claude` that runs the conversation.
pub struct Running {
    pub claude: Arc<Process>,
    /// The mode it was started in: going to or from the mode that skips
    /// everything takes another one.
    pub started: Mode,
}

/// What is done with what an agent says of a conversation taken up again.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Replay {
    /// It is said now.
    #[default]
    No,
    /// It is the past: shown, and nothing follows from it.
    Show,
    /// It is the past, and shown already.
    Skip,
}

/// The conversation with an agent that isn't Claude Code.
#[derive(Default)]
pub struct Acp {
    /// The agent that runs: it stays from a conversation to the next.
    pub link: Option<Arc<Link>>,
    /// Which one it is: what an older one says is dropped.
    pub number: u64,
    /// The conversations opened with it.
    pub opened: BTreeSet<String>,
    /// Whether the one shown is open with it.
    pub open: bool,
    /// It was made and nothing was said in it.
    pub unused: bool,
    /// The generation its models are asked for: the panel says to wait.
    pub connecting: Option<u64>,
    pub reader: Reader,
    pub replay: Replay,
    /// What it offers to set: for the conversation, or as last known.
    pub settings: Vec<Setting>,
    /// What each permission that waits is answered with.
    pub asks: BTreeMap<String, Value>,
    /// Asked to stop: asked again, it is ended.
    pub stopping: bool,
}

/// The mode the editor starts with: nothing is skipped unless it is confirmed
/// again.
fn kept_mode(mode: Mode) -> Mode {
    if mode == Mode::Bypass {
        Mode::Ask
    } else {
        mode
    }
}

#[derive(Default)]
pub struct State {
    pub data_dir: PathBuf,
    pub home: PathBuf,
    pub agents: Vec<Agent>,
    pub picked: usize,
    pub acp: Acp,
    pub picks: Picks,
    pub logins: BTreeMap<String, String>,
    /// What each agent offered to set the last time.
    pub offered: BTreeMap<String, Vec<Setting>>,
    /// How Claude asks in the conversation, and how in the next ones: what is
    /// allowed for a conversation ends with it.
    pub mode: Mode,
    pub picked_mode: Mode,
    pub follow: bool,
    pub every_folder: bool,
    pub trusted: BTreeSet<PathBuf>,
    /// What the settings page keeps, and what it shows waiting for Apply.
    pub model: String,
    pub extra_args: String,
    pub draft_model: String,
    pub draft_extra_args: String,
    pub configs: Configs,
    pub draft_configs: Configs,
    /// By agent: the model picked in the page and not kept (empty: its own
    /// choice).
    pub draft_models: BTreeMap<String, String>,
    /// The one whose settings are shown.
    pub settings_of: String,
    /// The other agents found, those turned off too.
    pub installed: Vec<AcpAgent>,
    pub settings_wait: bool,
    pub workspace: Vec<PathBuf>,
    /// The files open in the editor.
    pub open_files: BTreeSet<PathBuf>,
    /// The folder picked for the next conversations (none: the home one).
    pub chosen: Option<PathBuf>,
    pub chat: Chat,
    pub running: Option<Running>,
    /// Which `claude` what is heard comes from: that of an older one is
    /// dropped.
    pub generation: u64,
    pub sessions: Vec<Session>,
    /// A past conversation is being read.
    pub loading: bool,
    pub draft: String,
    /// The pictures given with it.
    pub attached: Vec<PathBuf>,
    pub field_height: Option<f32>,
    /// What was sent while the assistant works: said when it is done.
    pub queue: Vec<Message>,
    /// A message is on its way: another one waits.
    pub sending: bool,
    /// The models of Claude Code, by account, as last known.
    pub models: BTreeMap<String, Vec<Model>>,
    /// The commands, by agent and folder.
    pub commands: BTreeMap<(String, PathBuf), Vec<Slash>>,
    /// Where `claude` was asked what it offers.
    pub asked_offers: BTreeSet<(String, PathBuf)>,
    /// `claude` is too old to say what it thinks.
    pub old_claude: bool,
    pub changes: Changes,
    pub changes_open: bool,
    /// The list of the conversations is shown.
    pub sessions_open: bool,
    /// When the last step ended: what is written after is of the next one.
    pub since: Option<SystemTime>,
    /// By command that runs: what the files it names held.
    pub held: BTreeMap<String, Snapshot>,
    /// The usage limits last heard, by account.
    pub limits: BTreeMap<String, Limits>,
    /// What the status line printed, drawn, and its height.
    pub status: Option<(vt100::Parser, u16)>,
    pub status_printed: String,
    pub status_cols: u16,
    pub shown: bool,
    /// The editor draws pictures (2.22): an older one can't read a panel that
    /// has some.
    pub draws_pictures: bool,
    /// Numbers the control requests sent.
    pub requests: u64,
}

impl State {
    pub fn agent(&self) -> Option<&Agent> {
        self.agents.get(self.picked)
    }

    /// The account of Claude Code, when the conversation is with it.
    pub fn account(&self) -> Option<&Account> {
        match self.agent()? {
            Agent::Claude(account) => Some(account),
            Agent::Acp(_) => None,
        }
    }

    pub fn is_acp(&self) -> bool {
        matches!(self.agent(), Some(Agent::Acp(_)))
    }

    /// The agent in a sentence.
    pub fn who(&self) -> String {
        self.agent().map_or("Claude", Agent::name).to_string()
    }

    pub fn key(&self) -> String {
        self.agent().map(Agent::key).unwrap_or_default()
    }

    /// The agents found now; the one picked stays if it is among them, and as
    /// it was while a conversation is open. Returns whether it is to be started anew.
    pub fn found(&mut self, mut agents: Vec<Agent>) -> bool {
        let mut anew = false;
        if let Some(agent) = self.agent() {
            let key = agent.key();
            // An account of Claude Code renamed is known by its folder.
            let dir = |a: &Agent| match a {
                Agent::Claude(account) => Some(account.dir.clone()),
                Agent::Acp(_) => None,
            };
            let renamed = |a: &Agent| dir(a).is_some() && dir(a) == dir(agent);
            let at = agents.iter().position(renamed);
            match at.or_else(|| agents.iter().position(|a| a.key() == key)) {
                Some(at) => {
                    if !agents[at].same(agent) {
                        if self.in_conversation() {
                            agents[at] = agent.clone();
                        } else {
                            anew = true;
                        }
                    }
                    self.picked = at;
                }
                None if self.in_conversation() || agents.is_empty() => {
                    agents.push(agent.clone());
                    self.picked = agents.len() - 1;
                }
                // Hidden, or gone: the first one takes its place.
                None => {
                    self.picked = 0;
                    anew = true;
                }
            }
        }
        self.agents = agents;
        anew
    }

    pub fn in_conversation(&self) -> bool {
        self.chat.session.is_some()
            || self.chat.busy
            || self.loading
            || self.sending
            || self.acp.connecting.is_some()
    }

    /// What the agent offers to set is known, or known again. What it sets
    /// by itself in a `new` conversation is kept, for the next ones.
    pub fn offer(&mut self, mut settings: Vec<Setting>, new: bool) {
        self.acp.settings.clone_from(&settings);
        let key = self.key();
        if !new {
            for old in self.offered.get(&key).into_iter().flatten() {
                let same = settings.iter_mut().find(|s| s.id == old.id);
                if let Some(s) = same.filter(|s| s.values.iter().any(|(v, _)| *v == old.current)) {
                    s.current.clone_from(&old.current);
                }
            }
        }
        if self.offered.get(&key) != Some(&settings) {
            self.offered.insert(key, settings);
            if let Ok(json) = serde_json::to_string(&self.offered) {
                let _ = std::fs::write(self.data_dir.join("offered.json"), json);
            }
        }
    }

    /// A value is picked, for this conversation and the next ones.
    pub fn pick(&mut self, setting: &str, value: &str) {
        if let Some(s) = self.acp.settings.iter_mut().find(|s| s.id == setting) {
            s.current = value.to_string();
        }
        let key = self.key();
        self.picks
            .entry(key)
            .or_default()
            .insert(setting.to_string(), value.to_string());
    }

    /// What was picked for the agent.
    pub fn picked_settings(&self) -> BTreeMap<String, String> {
        self.picks.get(&self.key()).cloned().unwrap_or_default()
    }

    /// No conversation with the agent: what it offers is as last known, with
    /// what was picked. How it asks before it acts is picked for a
    /// conversation only.
    pub fn no_session(&mut self) {
        let mut settings = self.offered.get(&self.key()).cloned().unwrap_or_default();
        let key = self.key();
        let picks = self.picks.entry(key).or_default();
        for setting in &mut settings {
            if setting.category == "mode" {
                picks.remove(&setting.id);
            }
            if let Some(value) = picks.get(&setting.id) {
                setting.current.clone_from(value);
            }
        }
        let acp = &mut self.acp;
        acp.settings = settings;
        acp.open = false;
        acp.unused = false;
        acp.stopping = false;
        acp.replay = Replay::No;
        acp.reader = Reader::default();
        acp.asks.clear();
    }

    /// The folder of the conversation: where it began; for a new one, the
    /// one picked, else the home folder.
    pub fn folder(&self) -> Option<&Path> {
        self.chat
            .folder
            .as_deref()
            .or(self.chosen.as_deref())
            .or_else(|| (!self.home.as_os_str().is_empty()).then_some(self.home.as_path()))
    }

    /// What could not be said goes back in the field, before what is there.
    pub fn give_back(&mut self, message: Message) {
        if self.draft.trim().is_empty() {
            self.draft = message.text;
        } else if !message.text.is_empty() {
            self.draft = format!("{}\n\n{}", message.text, self.draft);
        }
        let mut pictures = message.pictures;
        pictures.append(&mut self.attached);
        self.attached = pictures;
    }

    /// The same for all that waits.
    pub fn queue_back(&mut self) {
        for message in std::mem::take(&mut self.queue).into_iter().rev() {
            self.give_back(message);
        }
    }

    /// What Claude Code or the agent said it offers, here.
    pub fn offers(&mut self, models: Option<Vec<Model>>, commands: Option<Vec<Slash>>) {
        let key = self.key();
        if let Some(commands) = commands {
            if let Some(folder) = self.folder().map(Path::to_path_buf) {
                self.commands.insert((key.clone(), folder), commands);
            }
        }
        if let Some(models) = models {
            if self.models.get(&key) != Some(&models) {
                self.models.insert(key, models);
                if let Ok(json) = serde_json::to_string(&self.models) {
                    let _ = std::fs::write(self.data_dir.join("models.json"), json);
                }
            }
        }
    }

    /// The commands of the assistant in the folder of the conversation.
    pub fn slash_commands(&self) -> &[Slash] {
        let here = self.folder().map(|f| (self.key(), f.to_path_buf()));
        let commands = here.and_then(|here| self.commands.get(&here));
        commands.map(Vec::as_slice).unwrap_or_default()
    }

    /// The models of Claude Code: how each is asked for and named; and the
    /// one of the conversation, or of the next one.
    pub fn claude_models(&self) -> (Vec<(String, String)>, String) {
        let known = self.models.get(&self.key()).map(Vec::as_slice);
        let known = known.unwrap_or_default();
        let name = crate::statusline::model_name;
        let default = match known.iter().find(|m| m.value == DEFAULT) {
            Some(model) if !model.id.is_empty() => {
                t!("ai.model_default", model = name(&model.id)).into_owned()
            }
            _ => t!("ai.model_default_unknown").into_owned(),
        };
        let mut models = vec![(DEFAULT.to_string(), default)];
        if known.is_empty() {
            models.extend(["opus", "sonnet", "haiku"].map(|alias| {
                let label = name(&format!("claude-{alias}"));
                (alias.to_string(), label)
            }));
        }
        let others = known.iter().filter(|m| m.value != DEFAULT);
        models.extend(others.map(|m| (m.value.clone(), m.name.clone())));
        let next = match self.model.trim() {
            "" => DEFAULT,
            model => model,
        };
        let running = self.chat.model.as_str();
        let is = |m: &&Model| m.id == running || m.value == running;
        let picked = match &self.chat.picked_model {
            Some(picked) => picked.as_str(),
            None if running.is_empty() => next,
            None => {
                let mut same = known.iter().filter(is);
                let asked = same.clone().find(|m| m.value == next);
                let other = || same.find(|m| m.value != DEFAULT);
                asked
                    .or_else(other)
                    .map_or(running, |model| model.value.as_str())
            }
        }
        .to_string();
        if !models.iter().any(|(value, _)| *value == picked) {
            models.push((picked.clone(), name(&picked)));
        }
        (crate::acp::protocol::named(models), picked)
    }

    /// The folders the list offers (see [`crate::folders::choices`]).
    pub fn folders(&self) -> Vec<(String, PathBuf)> {
        crate::folders::choices(&self.home, &self.workspace, &self.open_files, self.folder())
    }

    pub fn settings(&self) -> Settings {
        Settings {
            account: self.key(),
            mode: kept_mode(self.picked_mode).name().into(),
            follow: self.follow,
            every_folder: self.every_folder,
            trusted: self.trusted.clone(),
            model: self.model.clone(),
            extra_args: self.extra_args.clone(),
            // How an agent asks is not kept.
            picks: self
                .picks
                .iter()
                .map(|(agent, picks)| {
                    let mode = |id: &String| {
                        self.offered
                            .get(agent)
                            .into_iter()
                            .flatten()
                            .any(|s| s.id == *id && s.category == "mode")
                    };
                    let kept = picks.iter().filter(|(id, _)| !mode(id));
                    (
                        agent.clone(),
                        kept.map(|(k, v)| (k.clone(), v.clone())).collect(),
                    )
                })
                .collect(),
            logins: self.logins.clone(),
            agents: self.configs.clone(),
            field_height: self.field_height,
        }
    }

    pub fn save(&self) {
        if let Ok(json) = serde_json::to_string_pretty(&self.settings()) {
            let _ = std::fs::write(self.data_dir.join("settings.json"), json);
        }
    }

    pub fn load(&mut self, settings: Settings) {
        self.picked = self
            .agents
            .iter()
            .position(|a| a.key() == settings.account)
            .unwrap_or(0);
        self.mode = kept_mode(Mode::from_name(&settings.mode).unwrap_or_default());
        self.picked_mode = self.mode;
        self.follow = settings.follow;
        self.field_height = settings.field_height;
        self.every_folder = settings.every_folder;
        self.trusted = settings.trusted;
        self.draft_model = settings.model.clone();
        self.draft_extra_args = settings.extra_args.clone();
        self.model = settings.model;
        self.extra_args = settings.extra_args;
        self.picks = settings.picks;
        self.logins = settings.logins;
        self.draft_configs = settings.agents.clone();
        self.configs = settings.agents;
        self.no_session();
    }

    /// The models an agent offers, as last known, and the one picked for the
    /// next conversations (empty: its own choice).
    pub fn model_of(&self, agent: &str) -> Option<(&Setting, String)> {
        let key = format!("acp:{agent}");
        let mut offered = self.offered.get(&key)?.iter();
        let setting = offered.find(|s| s.category == "model" && s.values.len() > 1)?;
        let picked = self.picks.get(&key).and_then(|p| p.get(&setting.id));
        Some((setting, picked.cloned().unwrap_or_default()))
    }

    /// How many settings of the page are changed and not kept.
    pub fn settings_pending(&self) -> usize {
        let ais: BTreeSet<&String> = self
            .configs
            .keys()
            .chain(self.draft_configs.keys())
            .collect();
        let nothing = Config::default();
        let configs = ais.into_iter().map(|ai| {
            match (self.configs.get(ai), self.draft_configs.get(ai)) {
                // One added, or removed: not each of its fields.
                (None, Some(_)) | (Some(_), None) if agents::is_own(ai) => 1,
                (kept, draft) => kept
                    .unwrap_or(&nothing)
                    .differences(draft.unwrap_or(&nothing)),
            }
        });
        let models = self.draft_models.iter().filter(|(agent, model)| {
            self.model_of(agent)
                .is_some_and(|(_, picked)| picked != **model)
        });
        usize::from(self.model.trim() != self.draft_model.trim())
            + usize::from(self.extra_args.trim() != self.draft_extra_args.trim())
            + configs.sum::<usize>()
            + models.count()
    }

    pub fn settings_keep(&mut self) {
        self.model = self.draft_model.trim().to_string();
        self.extra_args = self.draft_extra_args.trim().to_string();
        let drafts = self.draft_configs.iter();
        self.configs = drafts.map(|(ai, c)| (ai.clone(), c.trimmed())).collect();
        self.configs.retain(|_, c| *c != Default::default());
        for (agent, model) in std::mem::take(&mut self.draft_models) {
            let Some(id) = self.model_of(&agent).map(|(s, _)| s.id.clone()) else {
                continue;
            };
            let picks = self.picks.entry(format!("acp:{agent}")).or_default();
            if model.is_empty() {
                picks.remove(&id);
            } else {
                picks.insert(id, model);
            }
        }
        self.forget_removed();
        self.save();
    }

    /// Nothing is kept of an account removed: another may take its place.
    fn forget_removed(&mut self) {
        let configs = &self.configs;
        let there = |key: &String| {
            let Some(id) = key.strip_prefix("acp:") else {
                return true;
            };
            let (ai, account) = id.split_once('/').unwrap_or((id, ""));
            let config = configs.get(ai);
            (config.is_some() || !agents::is_own(ai))
                && (account.is_empty()
                    || config.is_some_and(|c| c.accounts.iter().any(|a| a.id == account)))
        };
        self.picks.retain(|key, _| there(key));
        self.logins.retain(|key, _| there(key));
        self.offered.retain(|key, _| there(key));
        if let Ok(json) = serde_json::to_string(&self.offered) {
            let _ = std::fs::write(self.data_dir.join("offered.json"), json);
        }
    }

    pub fn settings_cancel(&mut self) {
        self.draft_model = self.model.clone();
        self.draft_extra_args = self.extra_args.clone();
        self.draft_configs = self.configs.clone();
        self.draft_models.clear();
    }

    pub fn settings_reset(&mut self) {
        self.draft_model.clear();
        self.draft_extra_args.clear();
        // What the user added is not a setting: it is removed by hand.
        for (ai, config) in &mut self.draft_configs {
            if !agents::is_own(ai) {
                let mut accounts = std::mem::take(&mut config.accounts);
                accounts.retain(|a| a.is_added());
                *config = Config {
                    accounts,
                    ..Config::default()
                };
            }
        }
        self.draft_configs.retain(|_, c| *c != Config::default());
        let agents = self.offered.keys().filter_map(|k| k.strip_prefix("acp:"));
        self.draft_models = agents.map(|a| (a.to_string(), String::new())).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Profile;

    #[test]
    fn the_model_shown_is_the_one_that_answers() {
        let data = tempfile::tempdir().unwrap();
        let mut state = State {
            data_dir: data.path().into(),
            ..State::default()
        };
        let labels = |state: &State| {
            let (models, picked) = state.claude_models();
            let label = models.iter().find(|(v, _)| *v == picked).unwrap().1.clone();
            (models.len(), label)
        };
        // Not known yet.
        assert_eq!(labels(&state), (4, "Default".into()));
        let model = |value: &str, name: &str, id: &str| Model {
            value: value.into(),
            name: name.into(),
            id: id.into(),
        };
        let offered = vec![
            model("default", "Default (recommended)", "claude-opus-5-5"),
            model("opus", "Opus 5.5", "claude-opus-5-5"),
            model("haiku", "Haiku 5.5", "claude-haiku-5-5"),
        ];
        state.offers(Some(offered), None);
        assert!(data.path().join("models.json").exists());
        assert_eq!(labels(&state), (3, "Default (Opus 5.5)".into()));
        // One of the settings that is not listed.
        state.model = "claude-opus-4-1".into();
        assert_eq!(labels(&state), (4, "Opus 4.1".into()));
        // The conversation has its own, that of the next ones aside.
        state.chat.model = "claude-haiku-5-5".into();
        assert_eq!(labels(&state), (3, "Haiku 5.5".into()));
        state.chat.model = "claude-opus-5-5".into();
        assert_eq!(labels(&state).1, "Opus 5.5");
        state.model.clear();
        assert_eq!(labels(&state).1, "Default (Opus 5.5)");
        state.chat.picked_model = Some("haiku".into());
        assert_eq!(labels(&state).1, "Haiku 5.5");
    }

    #[test]
    fn what_waits_goes_back_in_the_field_in_order() {
        let mut state = State {
            draft: "typed".into(),
            attached: vec!["/c.png".into()],
            queue: vec![
                Message {
                    text: "one".into(),
                    pictures: vec!["/a.png".into()],
                },
                "two".into(),
            ],
            ..State::default()
        };
        state.queue_back();
        assert_eq!(state.draft, "one\n\ntwo\n\ntyped");
        assert_eq!(
            state.attached,
            [PathBuf::from("/a.png"), PathBuf::from("/c.png")]
        );
        assert!(state.queue.is_empty());
    }

    #[test]
    fn skipping_everything_is_not_kept() {
        let mut state = State {
            picked_mode: Mode::Bypass,
            ..State::default()
        };
        assert_eq!(state.settings().mode, "default");
        // As an earlier version wrote it.
        state.load(Settings {
            mode: "bypassPermissions".into(),
            ..Settings::default()
        });
        assert_eq!((state.mode, state.picked_mode), (Mode::Ask, Mode::Ask));
        state.picked_mode = Mode::Plan;
        assert_eq!(state.settings().mode, "plan");
    }

    #[test]
    fn what_is_picked_for_an_agent_is_kept_but_how_it_asks() {
        let agent = |name: &str| {
            Agent::Acp(AcpAgent {
                id: name.into(),
                name: name.into(),
                command: vec!["x".into()],
                ..AcpAgent::default()
            })
        };
        let setting = |id: &str, current: &str| Setting {
            id: id.into(),
            name: id.into(),
            category: id.into(),
            current: current.into(),
            values: ["m1", "m2", "ask", "yolo"]
                .map(|v| (v.to_string(), v.to_string()))
                .to_vec(),
            legacy: false,
        };
        let data = tempfile::tempdir().unwrap();
        let mut state = State {
            data_dir: data.path().into(),
            agents: vec![agent("A"), agent("B")],
            picked: 1,
            ..State::default()
        };
        state.offer(vec![setting("model", "m1"), setting("mode", "ask")], true);
        state.pick("model", "m2");
        state.pick("mode", "yolo");
        state.offer(vec![setting("model", "m2"), setting("mode", "yolo")], false);
        assert_eq!(state.acp.settings[1].current, "yolo");
        let kept = state.settings();
        assert_eq!(kept.account, "acp:B");
        assert_eq!(kept.picks["acp:B"].len(), 1, "{:?}", kept.picks);
        // The next conversation: the same model, asking again.
        state.no_session();
        assert_eq!(state.acp.settings[0].current, "m2");
        assert_eq!(state.acp.settings[1].current, "ask");
        // Another is found before it: the one picked stays; so it does in a
        // conversation when it is no longer found.
        state.found(vec![agent("0"), agent("A"), agent("B")]);
        assert_eq!(state.who(), "B");
        state.chat.session = Some("s".into());
        assert!(!state.found(vec![agent("0")]));
        assert_eq!((state.who().as_str(), state.agents.len()), ("B", 2));
        state.chat.session = None;
        assert!(state.found(vec![agent("0")]));
        assert_eq!((state.who().as_str(), state.agents.len()), ("0", 1));
    }

    #[test]
    fn what_was_added_stays_when_the_settings_are_reset_and_goes_when_removed() {
        let data = tempfile::tempdir().unwrap();
        let account = |id: &str| Profile {
            id: id.into(),
            dir: "/x".into(),
            ..Profile::default()
        };
        let codex = Config {
            args: "--x".into(),
            accounts: vec![account(""), account("a1")],
            ..Config::default()
        };
        let own = Config {
            name: "Mine".into(),
            args: "acp".into(),
            ..Config::default()
        };
        let mut state = State {
            data_dir: data.path().into(),
            draft_configs: Configs::from([("Codex".into(), codex), ("own-1".into(), own)]),
            ..State::default()
        };
        // Its arguments and two accounts; one AI.
        assert_eq!(state.settings_pending(), 4);
        for key in ["acp:Codex", "acp:Codex/a1", "acp:own-1", "acp:own-2"] {
            state.picks.insert(key.into(), BTreeMap::new());
        }
        state.settings_keep();
        assert_eq!(state.picks.len(), 3, "{:?}", state.picks);
        state.settings_reset();
        state.settings_keep();
        assert_eq!(state.configs["Codex"].accounts, [account("a1")]);
        assert_eq!(state.configs["Codex"].args, "");
        assert_eq!(state.configs["own-1"].args, "acp");
        state.draft_configs.clear();
        assert_eq!(state.settings_pending(), 2);
        state.settings_keep();
        assert_eq!(state.picks.keys().collect::<Vec<_>>(), ["acp:Codex"]);
    }

    #[test]
    fn an_account_changed_is_started_anew_but_not_in_a_conversation() {
        let account = |name: &str, dir: &str| {
            Agent::Claude(Account {
                name: name.into(),
                dir: dir.into(),
                ..Account::default()
            })
        };
        let mut state = State {
            agents: vec![account("a", "/a"), account("b", "/b")],
            picked: 1,
            ..State::default()
        };
        // Renamed: the same one.
        assert!(!state.found(vec![account("a", "/a"), account("c", "/b")]));
        assert_eq!(state.key(), "c");
        state.chat.session = Some("s".into());
        assert!(!state.found(vec![account("c", "/else")]));
        assert_eq!(state.account().unwrap().dir, Path::new("/b"));
        state.chat.session = None;
        assert!(state.found(vec![account("c", "/else")]));
        assert_eq!(state.account().unwrap().dir, Path::new("/else"));
    }
}
