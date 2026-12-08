//! The accounts of Claude Code on this machine: each is a configuration
//! folder (`CLAUDE_CONFIG_DIR`), as the shell functions `claude-perso` and
//! `claude-team` set it. The plugin never reads what is in them to log in:
//! `claude` does.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Account {
    pub name: String,
    /// Its configuration folder.
    pub dir: PathBuf,
    /// `~/.claude`, which `claude` uses by itself: no variable is set, as
    /// setting it would move where it keeps its state.
    #[serde(default)]
    pub standard: bool,
    /// Another program than the `claude` found.
    #[serde(default)]
    pub program: Option<PathBuf>,
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// `~/.claude` and each `~/.claude-<name>` that is a configuration folder;
/// then those of `accounts.json` (a name already there is replaced).
pub fn detect(home: &Path, extra: Option<&str>) -> Vec<Account> {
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
    let mut accounts: Vec<Account> = std::fs::read_dir(home)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let file = entry.file_name().into_string().ok()?;
            let dir = entry.path();
            let (name, standard) = match file.strip_prefix(".claude-") {
                Some(name) => (name.to_string(), false),
                None if file == ".claude" => ("claude".to_string(), true),
                None => return None,
            };
            (dir.is_dir() && is_config(&dir)).then_some(Account {
                name,
                dir,
                standard,
                program: None,
            })
        })
        .collect();
    accounts.sort_by(|a, b| (!a.standard, &a.name).cmp(&(!b.standard, &b.name)));
    let extra: Vec<Account> = extra
        .and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default();
    for account in extra {
        match accounts.iter_mut().find(|a| a.name == account.name) {
            Some(old) => *old = account,
            None => accounts.push(account),
        }
    }
    if accounts.is_empty() {
        accounts.push(Account {
            name: "claude".into(),
            dir: home.join(".claude"),
            standard: true,
            program: None,
        });
    }
    accounts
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
        let names: Vec<String> = detect(home.path(), None)
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(names, ["claude", "perso", "team"]);
        let extra =
            r#"[{"name":"team","dir":"/elsewhere"},{"name":"work","dir":"/w","program":"/bin/c"}]"#;
        let accounts = detect(home.path(), Some(extra));
        assert_eq!(accounts[2].dir, Path::new("/elsewhere"));
        assert_eq!(accounts[3].program(), Path::new("/bin/c"));
        let line = accounts[1].status_line(home.path()).unwrap();
        assert!(line.contains(".claude-statusline.sh"), "{line}");
        std::fs::write(
            accounts[1].dir.join("settings.json"),
            r#"{"statusLine":{"type":"command","command":"mine"}}"#,
        )
        .unwrap();
        assert_eq!(accounts[1].status_line(home.path()).unwrap(), "mine");
        assert_eq!(detect(Path::new("/nowhere"), None)[0].name, "claude");
    }

    #[test]
    fn only_the_standard_account_sets_no_variable() {
        let account = |standard| Account {
            name: "a".into(),
            dir: "/c".into(),
            standard,
            program: None,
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
