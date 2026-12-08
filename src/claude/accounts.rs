//! The accounts of Claude Code on this machine: each is a configuration
//! folder (`CLAUDE_CONFIG_DIR`), as the shell functions `claude-perso` and
//! `claude-team` set it. The plugin never reads what is in them to log in:
//! `claude` does.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

use crate::config::{self, Config, Profile};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Account {
    pub name: String,
    /// Its configuration folder.
    pub dir: PathBuf,
    /// `~/.claude`, which `claude` uses by itself: no variable is set, as
    /// setting it would move where it keeps its state.
    pub standard: bool,
    /// Another program than the `claude` found.
    pub program: Option<PathBuf>,
    /// More variables for it.
    pub env: BTreeMap<String, String>,
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// `~/.claude` and each `~/.claude-<name>` that is a configuration folder,
/// unless it was added by hand.
pub fn found(home: &Path, config: &Config) -> Vec<Profile> {
    let added: Vec<PathBuf> = config
        .accounts
        .iter()
        .filter(|a| a.is_added())
        .filter_map(|a| config::path(home, &a.dir))
        .collect();
    let is_config = |dir: &Path| {
        [
            "projects",
            "settings.json",
            ".claude.json",
            ".credentials.json",
        ]
        .iter()
        .any(|f| dir.join(f).exists())
    };
    let mut found: Vec<Profile> = std::fs::read_dir(home)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let file = entry.file_name().into_string().ok()?;
            let dir = entry.path();
            let name = match file.strip_prefix(".claude-") {
                Some(name) => name,
                None if file == ".claude" => STANDARD,
                None => return None,
            };
            (dir.is_dir() && is_config(&dir) && !added.contains(&dir)).then(|| profile(name, &dir))
        })
        .collect();
    let standard = home.join(".claude").display().to_string();
    found.sort_by(|a, b| (a.dir != standard, &a.name).cmp(&(b.dir != standard, &b.name)));
    if found.is_empty() && added.is_empty() {
        found.push(profile(STANDARD, &home.join(".claude")));
    }
    found
}

/// How the account of `~/.claude` is named.
pub const STANDARD: &str = "claude";

fn profile(name: &str, dir: &Path) -> Profile {
    let dir = dir.display().to_string();
    Profile {
        id: dir.clone(),
        name: name.to_string(),
        dir,
        ..Profile::default()
    }
}

/// The accounts the chat offers.
pub fn detect(home: &Path, config: &Config) -> Vec<Account> {
    let mut accounts: Vec<Account> = Vec::new();
    let mut names = Vec::new();
    for profile in config.profiles(found(home, config)) {
        let Some(dir) = config::path(home, &profile.dir).filter(|_| !profile.off) else {
            continue;
        };
        let name = match profile.shown_name() {
            name if name.is_empty() => STANDARD.to_string(),
            name => name,
        };
        let name = config::unique(name, &names);
        names.push(name.clone());
        let mut env = config::variables(&config.env).unwrap_or_default();
        env.extend(config::variables(&profile.env).unwrap_or_default());
        accounts.push(Account {
            name,
            standard: dir == home.join(".claude"),
            dir,
            program: [&profile.program, &config.program]
                .into_iter()
                .find_map(|p| config::path(home, p)),
            env,
        });
    }
    accounts
}

/// The accounts of `accounts.json`, where they were before the settings page
/// had them. A name already there was replaced.
pub fn older(home: &Path, json: &str) -> Vec<Profile> {
    #[derive(Deserialize)]
    struct Older {
        name: String,
        dir: PathBuf,
        program: Option<PathBuf>,
    }
    let older: Vec<Older> = serde_json::from_str(json).unwrap_or_default();
    let found = found(home, &Config::default());
    let mut profiles = Vec::new();
    for (n, account) in older.into_iter().enumerate() {
        let same = found.iter().find(|f| f.name == account.name);
        let program = account.program.unwrap_or_default();
        profiles.push(Profile {
            id: same.map_or(format!("a{}", n + 1), |f| f.id.clone()),
            program: program.display().to_string(),
            ..profile(&account.name, &account.dir)
        });
    }
    profiles
}

/// The `claude` to run: an editor started from the desktop may not have the
/// folders of the shell in its `PATH`.
pub fn find_program(home: &Path, path: &str) -> PathBuf {
    crate::acp::agents::folders(home, path)
        .into_iter()
        .chain([home.join(".claude/local")])
        .map(|dir| dir.join("claude"))
        .find(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("claude"))
}

impl Account {
    pub fn program(&self) -> PathBuf {
        self.program
            .clone()
            .unwrap_or_else(|| find_program(&home(), &std::env::var("PATH").unwrap_or_default()))
    }

    /// The command that starts its `claude`.
    pub fn command(&self) -> Command {
        let program = self.program();
        let mut command = Command::new(&program);
        self.apply(&mut command);
        // Installed with npm, it needs the `node` beside it: after all the
        // rest, so that what the user runs stays what it is.
        let path = std::env::var_os("PATH").unwrap_or_default();
        let mut path: Vec<PathBuf> = std::env::split_paths(&path).collect();
        let beside = program.parent().filter(|p| p.is_absolute());
        if let Some(beside) = beside.filter(|b| !path.iter().any(|p| p == b)) {
            path.push(beside.to_path_buf());
            if let Ok(path) = std::env::join_paths(path) {
                command.env("PATH", path);
            }
        }
        command
    }

    /// Sets a command to run as this account.
    pub fn apply(&self, command: &mut Command) {
        // An editor started from inside Claude Code must not pass the marks
        // of that session on.
        if std::env::var_os("CLAUDECODE").is_some() {
            for (key, _) in std::env::vars_os() {
                let name = key.to_string_lossy();
                if name == "CLAUDECODE" || name.starts_with("CLAUDE_CODE_") {
                    command.env_remove(&key);
                }
            }
        }
        command.envs(&self.env);
        if self.standard {
            command.env_remove("CLAUDE_CONFIG_DIR");
        } else {
            command.env("CLAUDE_CONFIG_DIR", &self.dir);
        }
    }

    /// The status line its settings name, else `~/.claude-statusline.sh`.
    pub fn status_line(&self, home: &Path) -> Option<String> {
        let set = std::fs::read_to_string(self.dir.join("settings.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|v| v["statusLine"]["command"].as_str().map(str::to_string));
        set.or_else(|| {
            let script = home.join(".claude-statusline.sh");
            script.is_file().then(|| {
                format!(
                    "bash '{}'",
                    script.display().to_string().replace('\'', r"'\''")
                )
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_configuration_folder_is_an_account() {
        let home = tempfile::tempdir().unwrap();
        for dir in [
            ".claude-team",
            ".claude-perso",
            ".claude",
            ".claude-empty",
            ".other",
        ] {
            std::fs::create_dir(home.path().join(dir)).unwrap();
        }
        for dir in [".claude-team", ".claude-perso", ".claude"] {
            std::fs::create_dir(home.path().join(dir).join("projects")).unwrap();
        }
        std::fs::write(home.path().join(".claude-statusline.sh"), "").unwrap();
        let names = |config: &Config| -> Vec<String> {
            let accounts = detect(home.path(), config);
            accounts.into_iter().map(|a| a.name).collect()
        };
        assert_eq!(names(&Config::default()), ["claude", "perso", "team"]);
        // As `accounts.json` said it.
        let older = older(
            home.path(),
            r#"[{"name":"team","dir":"/elsewhere"},{"name":"work","dir":"/w","program":"/bin/c"}]"#,
        );
        let mut config = Config {
            accounts: older,
            env: "A=1".into(),
            ..Config::default()
        };
        let accounts = detect(home.path(), &config);
        assert_eq!(accounts.len(), 4);
        assert!(accounts[0].standard && !accounts[1].standard);
        assert_eq!(accounts[2].dir, Path::new("/elsewhere"));
        assert_eq!(accounts[3].program(), Path::new("/bin/c"));
        assert_eq!(accounts[3].env["A"], "1");
        // One hidden, one renamed as another, one added without a name, one
        // whose folder is not a whole path.
        let id = |name: &str| home.path().join(name).display().to_string();
        let found = found(home.path(), &Config::default());
        config.accounts.clear();
        config.change(&found, &id(".claude"), |p| p.off = true);
        config.change(&found, &id(".claude-team"), |p| p.name = "perso".into());
        for (id, dir) in [("a1", "~/else/client"), ("a2", "client")] {
            config.accounts.push(Profile {
                id: id.into(),
                dir: dir.into(),
                ..Profile::default()
            });
        }
        assert_eq!(names(&config), ["perso", "perso 2", "client"]);
        let client = &detect(home.path(), &config)[2];
        assert_eq!(client.dir, home.path().join("else/client"));
        let line = accounts[1].status_line(home.path()).unwrap();
        assert!(line.contains(".claude-statusline.sh"), "{line}");
        std::fs::write(
            accounts[1].dir.join("settings.json"),
            r#"{"statusLine":{"type":"command","command":"mine"}}"#,
        )
        .unwrap();
        assert_eq!(accounts[1].status_line(home.path()).unwrap(), "mine");
        let none = detect(Path::new("/nowhere"), &Config::default());
        assert_eq!(none[0].name, "claude");
    }

    #[test]
    fn only_the_standard_account_sets_no_variable() {
        let account = |standard| Account {
            name: "a".into(),
            dir: "/c".into(),
            standard,
            ..Account::default()
        };
        let set = |a: Account| {
            let mut command = Command::new("x");
            a.apply(&mut command);
            command
                .get_envs()
                .find(|(k, _)| *k == "CLAUDE_CONFIG_DIR")
                .map(|(_, v)| v.map(|v| v.to_owned()))
        };
        assert_eq!(set(account(false)), Some(Some("/c".into())));
        assert_eq!(set(account(true)), Some(None), "removed");
    }
}
