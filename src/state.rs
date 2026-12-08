//! What the plugin holds: the accounts, the conversation and the choices.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::acp::agents::{AcpAgent, Configs};
use crate::acp::link::Link;
use crate::acp::protocol::{Reader, Setting};
use crate::agent::{Agent, Limits, Session};
use crate::changes::{Changes, Snapshot};
use crate::chat::Chat;
use crate::claude::accounts::Account;
use crate::claude::protocol::Mode;
use crate::process::Process;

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
    /// What the settings page says of each other agent.
    pub agents: Configs,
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

    /// The agents found now; the one picked stays.
    pub fn found(&mut self, mut agents: Vec<Agent>) {
        if let Some(agent) = self.agent() {
            let key = agent.key();
            self.picked = match agents.iter().position(|a| a.key() == key) {
                Some(at) => at,
                None => {
                    agents.push(agent.clone());
                    agents.len() - 1
                }
            };
        }
        self.agents = agents;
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
        let agents: BTreeSet<&String> = self
            .configs
            .keys()
            .chain(self.draft_configs.keys())
            .collect();
        let configs = agents.into_iter().map(|name| {
            let kept = self.configs.get(name).cloned().unwrap_or_default();
            let draft = self.draft_configs.get(name).cloned().unwrap_or_default();
            usize::from(kept.off != draft.off)
                + usize::from(kept.program != draft.program.trim())
                + usize::from(kept.args != draft.args.trim())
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
        self.configs = self.draft_configs.clone();
        for config in self.configs.values_mut() {
            config.program = config.program.trim().to_string();
            config.args = config.args.trim().to_string();
        }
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
        self.save();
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
        self.draft_configs.clear();
        let agents = self.offered.keys().filter_map(|k| k.strip_prefix("acp:"));
        self.draft_models = agents.map(|a| (a.to_string(), String::new())).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp::agents::AcpAgent;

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
                name: name.into(),
                command: vec!["x".into()],
                env: BTreeMap::new(),
                own: false,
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
        // Another is found before it: the one picked stays; so it does when
        // it is no longer found.
        state.found(vec![agent("0"), agent("A"), agent("B")]);
        assert_eq!(state.who(), "B");
        state.found(vec![agent("0")]);
        assert_eq!((state.who().as_str(), state.agents.len()), ("B", 2));
    }
}
