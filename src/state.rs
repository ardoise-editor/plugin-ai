//! What the plugin holds: the accounts, the conversation and the choices.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::changes::{Changes, Snapshot};
use crate::chat::Chat;
use crate::claude::accounts::Account;
use crate::claude::history::Session;
use crate::claude::process::Claude;
use crate::claude::protocol::{Limits, Mode};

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
}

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
        }
    }
}

/// The `claude` that runs the conversation.
pub struct Running {
    pub claude: Arc<Claude>,
    /// The mode it was started in: going to or from the mode that skips
    /// everything takes another one.
    pub started: Mode,
}

#[derive(Default)]
pub struct State {
    pub data_dir: PathBuf,
    pub home: PathBuf,
    pub accounts: Vec<Account>,
    pub picked: usize,
    pub mode: Mode,
    pub follow: bool,
    pub every_folder: bool,
    pub trusted: BTreeSet<PathBuf>,
    /// What the settings page keeps, and what it shows waiting for Apply.
    pub model: String,
    pub extra_args: String,
    pub draft_model: String,
    pub draft_extra_args: String,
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
    pub fn account(&self) -> Option<&Account> {
        self.accounts.get(self.picked)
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
            account: self.account().map(|a| a.name.clone()).unwrap_or_default(),
            mode: self.mode.name().into(),
            follow: self.follow,
            every_folder: self.every_folder,
            trusted: self.trusted.clone(),
            model: self.model.clone(),
            extra_args: self.extra_args.clone(),
        }
    }

    pub fn save(&self) {
        if let Ok(json) = serde_json::to_string_pretty(&self.settings()) {
            let _ = std::fs::write(self.data_dir.join("settings.json"), json);
        }
    }

    pub fn load(&mut self, settings: Settings) {
        self.picked = self
            .accounts
            .iter()
            .position(|a| a.name == settings.account)
            .unwrap_or(0);
        self.mode = Mode::from_name(&settings.mode).unwrap_or_default();
        self.follow = settings.follow;
        self.every_folder = settings.every_folder;
        self.trusted = settings.trusted;
        self.draft_model = settings.model.clone();
        self.draft_extra_args = settings.extra_args.clone();
        self.model = settings.model;
        self.extra_args = settings.extra_args;
    }

    /// How many settings of the page are changed and not kept.
    pub fn settings_pending(&self) -> usize {
        usize::from(self.model.trim() != self.draft_model.trim())
            + usize::from(self.extra_args.trim() != self.draft_extra_args.trim())
    }

    pub fn settings_keep(&mut self) {
        self.model = self.draft_model.trim().to_string();
        self.extra_args = self.draft_extra_args.trim().to_string();
        self.save();
    }

    pub fn settings_cancel(&mut self) {
        self.draft_model = self.model.clone();
        self.draft_extra_args = self.extra_args.clone();
    }

    pub fn settings_reset(&mut self) {
        self.draft_model.clear();
        self.draft_extra_args.clear();
    }
}
