//! What the settings page says of each AI: how it is started, and its
//! accounts. An account is a configuration folder of its own, or variables.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::claude::protocol::words;

/// The name Claude Code goes by among the AIs.
pub const CLAUDE: &str = "Claude";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Not offered in the chat.
    pub off: bool,
    /// Its program; empty: the one found.
    pub program: String,
    /// More arguments, typed on one line.
    pub args: String,
    /// Variables set for it: `NAME=value`, typed on one line.
    pub env: String,
    /// The name of an AI the user added.
    pub name: String,
    /// The accounts added, and what is changed of those found.
    pub accounts: Vec<Profile>,
}

/// By the name of the AI; `own-1`… for those the user added.
pub type Configs = BTreeMap<String, Config>;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    /// Its folder for one found, empty for the usual one of an AI, `a1`… for
    /// one added. It stays when the name changes.
    pub id: String,
    pub name: String,
    /// Its configuration folder, as typed.
    pub dir: String,
    /// Its variables, for an AI whose folder can't be changed.
    pub env: String,
    /// Another program than the one of the AI.
    pub program: String,
    /// Not offered in the chat.
    pub off: bool,
}

impl Profile {
    pub fn is_added(&self) -> bool {
        !self.id.is_empty() && !self.id.starts_with('/')
    }

    /// The name given, else that of its folder.
    pub fn shown_name(&self) -> String {
        if !self.name.trim().is_empty() || !self.is_added() {
            return self.name.trim().to_string();
        }
        let folder = Path::new(self.dir.trim()).file_name();
        let folder = folder.map(|f| f.to_string_lossy().trim_start_matches('.').to_string());
        folder.unwrap_or_else(|| self.id.clone())
    }
}

impl Config {
    /// Without the spaces around what was typed.
    pub fn trimmed(&self) -> Config {
        let trim = |s: &String| s.trim().to_string();
        Config {
            off: self.off,
            program: trim(&self.program),
            args: trim(&self.args),
            env: trim(&self.env),
            name: trim(&self.name),
            accounts: self
                .accounts
                .iter()
                .map(|a| Profile {
                    id: a.id.clone(),
                    name: trim(&a.name),
                    dir: trim(&a.dir),
                    env: trim(&a.env),
                    program: trim(&a.program),
                    off: a.off,
                })
                .collect(),
        }
    }

    /// How many settings differ.
    pub fn differences(&self, other: &Config) -> usize {
        let (a, b) = (self.trimmed(), other.trimmed());
        let one_way = |a: &Config, b: &Config| {
            let same = |p: &&Profile| b.accounts.iter().any(|o| o.id == p.id);
            a.accounts.iter().filter(|p| !same(p)).count()
        };
        let changed = a.accounts.iter().filter(|p| {
            let other = b.accounts.iter().find(|o| o.id == p.id);
            other.is_some_and(|o| o != *p)
        });
        usize::from(a.off != b.off)
            + usize::from(a.program != b.program)
            + usize::from(a.args != b.args)
            + usize::from(a.env != b.env)
            + usize::from(a.name != b.name)
            + changed.count()
            + one_way(&a, &b)
            + one_way(&b, &a)
    }

    /// The accounts: those found, as the user changed them, then those added.
    pub fn profiles(&self, found: Vec<Profile>) -> Vec<Profile> {
        let changed = |p: Profile| {
            let kept = self.accounts.iter().find(|a| a.id == p.id);
            kept.cloned().unwrap_or(p)
        };
        let added = self.accounts.iter().filter(|a| a.is_added()).cloned();
        found.into_iter().map(changed).chain(added).collect()
    }

    /// Changes one of them. What is as it was found is not kept.
    pub fn change(&mut self, found: &[Profile], id: &str, change: impl FnOnce(&mut Profile)) {
        let mut all = self.profiles(found.to_vec());
        if let Some(profile) = all.iter_mut().find(|p| p.id == id) {
            change(profile);
        }
        all.retain(|p| !found.contains(p));
        self.accounts = all;
    }
}

/// The first of `prefix1`, `prefix2`… that is free.
pub fn free(prefix: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut ids = (1..).map(|n| format!("{prefix}{n}"));
    ids.find(|id| !taken(id)).unwrap_or_default()
}

/// A name no other has.
pub fn unique(name: String, taken: &[String]) -> String {
    if !taken.contains(&name) {
        return name;
    }
    let mut names = (2..).map(|n| format!("{name} {n}"));
    names.find(|n| !taken.contains(n)).unwrap_or(name)
}

/// A path typed, `~` being the home folder. None: not a whole path.
pub fn path(home: &Path, typed: &str) -> Option<PathBuf> {
    let typed = typed.trim();
    let path = match typed.strip_prefix('~') {
        Some("") => home.to_path_buf(),
        Some(rest) => home.join(rest.strip_prefix('/')?),
        None => PathBuf::from(typed),
    };
    path.is_absolute().then_some(path)
}

/// The variables of a line: `NAME=value OTHER="a b"`. What is not one is in
/// the error.
pub fn variables(line: &str) -> Result<BTreeMap<String, String>, String> {
    let mut variables = BTreeMap::new();
    for word in words(line) {
        let name = word.split_once('=').filter(|(name, _)| {
            let plain = |c: char| c.is_ascii_alphanumeric() || c == '_';
            name.chars().all(plain) && !name.starts_with(|c: char| c.is_ascii_digit())
        });
        match name {
            Some((name, value)) if !name.is_empty() => {
                variables.insert(name.to_string(), value.to_string());
            }
            _ => return Err(word),
        }
    }
    Ok(variables)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_accounts_found_are_changed_and_others_are_added() {
        let found = vec![Profile {
            id: "/h/.claude-team".into(),
            name: "team".into(),
            dir: "/h/.claude-team".into(),
            ..Profile::default()
        }];
        let mut config = Config::default();
        config.change(&found, "/h/.claude-team", |p| p.name = "work".into());
        assert_eq!(config.profiles(found.clone())[0].name, "work");
        assert_eq!(Config::default().differences(&config), 1);
        // As it was: nothing is kept.
        config.change(&found, "/h/.claude-team", |p| p.name = "team".into());
        assert_eq!(config, Config::default());

        config.accounts.push(Profile {
            id: "a1".into(),
            dir: "~/x/.mine ".into(),
            ..Profile::default()
        });
        config.change(&found, "/h/.claude-team", |p| p.off = true);
        let all = config.profiles(found);
        assert_eq!(all.len(), 2);
        assert!(all[0].off && all[1].is_added());
        assert_eq!(all[1].shown_name(), "mine");
        // The folder went: only what was added stays.
        assert_eq!(config.profiles(Vec::new()).len(), 1);
        assert_eq!(config.differences(&config.trimmed()), 0);
    }

    #[test]
    fn what_is_typed_is_read() {
        let home = Path::new("/h");
        assert_eq!(path(home, " ~/a b "), Some("/h/a b".into()));
        assert_eq!(path(home, "~"), Some("/h".into()));
        assert_eq!(path(home, "/x"), Some("/x".into()));
        assert!(path(home, "x").is_none() && path(home, "~x").is_none());
        assert!(path(home, "").is_none());
        let read = variables("A=1 B_2=\"x y=z\" C=").unwrap();
        assert_eq!((read["A"].as_str(), read["B_2"].as_str()), ("1", "x y=z"));
        assert_eq!(read["C"], "");
        for wrong in ["A", "=x", "2A=1", "A-B=1"] {
            assert_eq!(variables(wrong), Err(wrong.to_string()));
        }
        assert_eq!(unique("a".into(), &["a".into(), "a 2".into()]), "a 3");
        assert_eq!(free("own-", |id| id == "own-1"), "own-2");
    }
}
