//! The agents of this machine: those known whose program is found, and those
//! added in the settings page, with their accounts. The plugin installs none:
//! each logs in by itself.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::claude::protocol::words;
use crate::config::{self, Configs, Profile, CLAUDE};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AcpAgent {
    /// What finds it again: the AI, and its account when it isn't the usual
    /// one.
    pub id: String,
    /// The AI it is an account of.
    pub ai: String,
    pub name: String,
    /// The program and its arguments.
    pub command: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// The folder of the account, and the variable that says it.
    pub folder: Option<(&'static str, PathBuf)>,
    /// Not offered in the chat.
    pub off: bool,
}

/// What finds an account of an AI again.
pub fn id(ai: &str, profile: &Profile) -> String {
    if profile.id.is_empty() {
        ai.to_string()
    } else {
        format!("{ai}/{}", profile.id)
    }
}

/// An agent known.
pub struct Known {
    pub name: &'static str,
    /// The program looked for.
    pub program: &'static str,
    /// What makes it speak the protocol.
    arguments: &'static [&'static str],
    /// What is set for it unless the user set it.
    env: &'static [(&'static str, &'static str)],
    /// The variable that gives it another folder, its login with it. Empty:
    /// none does.
    pub folder: &'static str,
    /// The command that installs it, for the settings page.
    pub install: &'static str,
}

/// OpenCode changes files and runs commands without asking unless told so;
/// this comes before what the folder says.
const OPENCODE_ASKS: (&str, &str) = (
    "OPENCODE_CONFIG_CONTENT",
    r#"{"permission":{"edit":"ask","bash":"ask","shell":"ask"}}"#,
);

/// Started as the registry of the protocol does. Some can't run without the
/// install script of their package, which npm skips unless allowed.
pub const KNOWN: &[Known] = &[
    Known {
        name: "OpenCode",
        program: "opencode",
        arguments: &["acp"],
        env: &[OPENCODE_ASKS],
        folder: "XDG_DATA_HOME",
        install: "npm install -g --allow-scripts=opencode-ai opencode-ai",
    },
    Known {
        name: "Codex",
        program: "codex-acp",
        arguments: &[],
        env: &[],
        folder: "CODEX_HOME",
        install: "npm install -g @agentclientprotocol/codex-acp",
    },
    Known {
        name: "Gemini",
        program: "gemini",
        arguments: &["--acp"],
        env: &[],
        folder: "GEMINI_CLI_HOME",
        install: "npm install -g @google/gemini-cli",
    },
    Known {
        name: "GitHub Copilot",
        program: "copilot",
        arguments: &["--acp"],
        env: &[],
        folder: "COPILOT_HOME",
        install: "npm install -g @github/copilot",
    },
    Known {
        name: "Mistral Vibe",
        program: "vibe-acp",
        arguments: &[],
        env: &[],
        folder: "VIBE_HOME",
        install: "uv tool install --python 3.14 mistral-vibe",
    },
    Known {
        name: "Cursor",
        program: "cursor-agent",
        arguments: &["acp"],
        env: &[],
        // `CURSOR_CONFIG_DIR` leaves its login where it was.
        folder: "",
        install: "curl -fsS https://cursor.com/install | bash",
    },
    Known {
        name: "Qwen Code",
        program: "qwen",
        arguments: &["--acp"],
        env: &[],
        folder: "QWEN_HOME",
        install: "npm install -g @qwen-code/qwen-code",
    },
    Known {
        name: "Kimi Code",
        program: "kimi",
        arguments: &["acp"],
        env: &[],
        folder: "KIMI_CODE_HOME",
        install: "npm install -g --allow-scripts=@moonshot-ai/kimi-code @moonshot-ai/kimi-code",
    },
    Known {
        name: "Grok",
        program: "grok",
        arguments: &["agent", "stdio"],
        env: &[],
        folder: "GROK_HOME",
        install: "npm install -g --allow-scripts=@xai-official/grok @xai-official/grok",
    },
    Known {
        name: "goose",
        program: "goose",
        arguments: &["acp"],
        env: &[],
        // Its keys are in the keyring, whatever its folder.
        folder: "",
        install: "curl -fsSL https://github.com/aaif-goose/goose/releases/download/stable/download_cli.sh | bash",
    },
];

/// Where programs are: an editor started from the desktop may not have the
/// folders of the shell in its `PATH`.
pub fn folders(home: &Path, path: &str) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = std::env::split_paths(path)
        .filter(|p| p.is_absolute())
        .collect();
    folders.extend(
        [
            ".local/bin",
            ".opencode/bin",
            ".bun/bin",
            ".npm-global/bin",
            ".cargo/bin",
        ]
        .map(|f| home.join(f)),
    );
    // The programs npm installs with the versions of Node of nvm, the latest
    // first.
    let mut versions: Vec<(Vec<u32>, PathBuf)> = std::fs::read_dir(home.join(".nvm/versions/node"))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|v| {
            let name = v.file_name().to_string_lossy().into_owned();
            let numbers = name
                .trim_start_matches('v')
                .split('.')
                .filter_map(|n| n.parse().ok())
                .collect();
            (numbers, v.path().join("bin"))
        })
        .collect();
    versions.sort_by(|a, b| b.0.cmp(&a.0));
    folders.extend(versions.into_iter().map(|v| v.1));
    folders.extend(["/usr/local/bin", "/opt/homebrew/bin"].map(PathBuf::from));
    folders
}

/// Whether an AI is one the user added.
pub fn is_own(ai: &str) -> bool {
    ai != CLAUDE && !KNOWN.iter().any(|k| k.name == ai)
}

/// The accounts of an AI before the user says anything: the usual one.
pub fn usual() -> Vec<Profile> {
    vec![Profile::default()]
}

/// The agents known that are found, then those the user added, with their
/// accounts. Those turned off are among them.
pub fn detect(folders: &[PathBuf], home: &Path, configs: &Configs) -> Vec<AcpAgent> {
    let mut agents: Vec<AcpAgent> = Vec::new();
    let mut names = Vec::new();
    let own = configs.keys().map(String::as_str).filter(|ai| is_own(ai));
    for ai in KNOWN.iter().map(|k| k.name).chain(own) {
        let known = KNOWN.iter().find(|k| k.name == ai);
        let config = configs.get(ai).cloned().unwrap_or_default();
        // Not from the folder the plugin happens to run in.
        let chosen = |p: &str| config::path(home, p).filter(|p| p.is_file());
        let program = match known.filter(|_| config.program.trim().is_empty()) {
            Some(known) => {
                let mut programs = folders.iter().map(|f| f.join(known.program));
                programs.find(|p| p.is_file())
            }
            None => chosen(&config.program),
        };
        let Some(program) = program.as_deref().and_then(Path::to_str) else {
            continue;
        };
        let mut command = vec![program.to_string()];
        command.extend(
            known
                .iter()
                .flat_map(|k| k.arguments)
                .map(|a| a.to_string()),
        );
        command.extend(words(&config.args));
        let label = match config.name.trim() {
            "" if known.is_none() => Path::new(program)
                .file_name()
                .map_or(ai.to_string(), |f| f.to_string_lossy().into_owned()),
            "" => ai.to_string(),
            name => name.to_string(),
        };
        for profile in config.profiles(usual()) {
            let variable = known.map_or("", |k| k.folder);
            let dir = config::path(home, &profile.dir);
            let folder = dir.filter(|_| profile.is_added() && !variable.is_empty());
            let own = config::variables(&profile.env).unwrap_or_default();
            // Nothing sets it apart: it would be the usual account.
            if profile.is_added() && folder.is_none() && own.is_empty() {
                continue;
            }
            let mut env: BTreeMap<String, String> = known
                .iter()
                .flat_map(|k| k.env)
                .filter(|(key, _)| std::env::var_os(key).is_none())
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            env.extend(config::variables(&config.env).unwrap_or_default());
            env.extend(own);
            let name = match profile.shown_name() {
                account if account.is_empty() => label.clone(),
                account => format!("{label} · {account}"),
            };
            let name = config::unique(name, &names);
            names.push(name.clone());
            agents.push(AcpAgent {
                id: id(ai, &profile),
                ai: ai.to_string(),
                name,
                command: command.clone(),
                env,
                folder: folder.map(|folder| (variable, folder)),
                off: config.off || profile.off,
            });
        }
    }
    agents
}

impl AcpAgent {
    /// The command that starts it. `folders`: where it finds what it runs
    /// (`node`, for many).
    pub fn command(&self, folders: &[PathBuf]) -> Command {
        let program = self.command.first().map(String::as_str).unwrap_or_default();
        let mut command = Command::new(program);
        command.args(self.command.iter().skip(1));
        // What is beside it first: the `node` it was installed with.
        let beside = Path::new(program).parent().filter(|p| p.is_absolute());
        let path = beside
            .map(Path::to_path_buf)
            .into_iter()
            .chain(folders.iter().cloned());
        if let Ok(path) = std::env::join_paths(path) {
            command.env("PATH", path);
        }
        command.envs(&self.env);
        if let Some((variable, folder)) = &self.folder {
            // Some want it to be there.
            let _ = std::fs::create_dir_all(folder);
            command.env(variable, folder);
        }
        command
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn the_agents_installed_are_found_and_others_are_added() {
        let home = tempfile::tempdir().unwrap();
        for program in [
            ".nvm/versions/node/v9.1.0/bin/gemini",
            ".nvm/versions/node/v26.13.0/bin/gemini",
            ".opencode/bin/opencode",
        ] {
            let file = home.path().join(program);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        }
        let folders: Vec<PathBuf> = folders(home.path(), "relative")
            .into_iter()
            .filter(|f| f.starts_with(home.path()))
            .collect();
        let agents = detect(&folders, home.path(), &Configs::new());
        let names: Vec<&str> = agents.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["OpenCode", "Gemini"]);
        assert_eq!(agents[0].command[1..], ["acp"]);
        assert!(agents[0].env["OPENCODE_CONFIG_CONTENT"].contains("\"edit\":\"ask\""));
        assert!(agents[1].command[0].contains("v26.13.0"), "the latest");
        let command = agents[1].command(&folders);
        let path = command.get_envs().find(|(k, _)| *k == "PATH").unwrap().1;
        assert!(path.unwrap().to_string_lossy().starts_with(
            &*home
                .path()
                .join(".nvm/versions/node/v26.13.0/bin")
                .to_string_lossy()
        ));
        // The program and the arguments of the settings page.
        let mine = home.path().join("mine");
        std::fs::write(&mine, "").unwrap();
        let config = |program: &Path| {
            Configs::from([(
                "Codex".to_string(),
                Config {
                    program: program.display().to_string(),
                    args: "--a \"b c\"".into(),
                    ..Config::default()
                },
            )])
        };
        let agents = detect(&[], home.path(), &config(&mine));
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].command, [mine.to_str().unwrap(), "--a", "b c"]);
        assert!(detect(&[], home.path(), &config(Path::new("/nowhere/codex"))).is_empty());
    }

    #[test]
    fn an_ai_has_accounts_and_the_user_adds_his_own() {
        let home = tempfile::tempdir().unwrap();
        for program in ["codex-acp", "cursor-agent", "mine", "opencode"] {
            std::fs::write(home.path().join(program), "").unwrap();
        }
        let account = |id: &str, name: &str, dir: &str, env: &str| Profile {
            id: id.into(),
            name: name.into(),
            dir: dir.into(),
            env: env.into(),
            ..Profile::default()
        };
        let with = |accounts: Vec<Profile>| Config {
            accounts,
            env: "ALL=1 A=0".into(),
            ..Config::default()
        };
        let mut configs = Configs::from([
            (
                "Codex".to_string(),
                with(vec![
                    account("a1", "pro", "~/codex-pro", ""),
                    account("a2", "nowhere", "", ""),
                ]),
            ),
            (
                "Cursor".to_string(),
                with(vec![account("a1", "pro", "~/ignored", "A=1")]),
            ),
            (
                "OpenCode".to_string(),
                with(vec![account("a1", "pro", "~/oc", "")]),
            ),
            (
                "own-1".to_string(),
                Config {
                    name: "Codex".into(),
                    program: "~/mine".into(),
                    args: "acp".into(),
                    ..Config::default()
                },
            ),
        ]);
        let folders = [home.path().to_path_buf()];
        let agents = detect(&folders, home.path(), &configs);
        let names: Vec<(&str, &str)> = agents
            .iter()
            .map(|a| (a.id.as_str(), a.name.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("OpenCode", "OpenCode"),
                ("OpenCode/a1", "OpenCode · pro"),
                ("Codex", "Codex"),
                ("Codex/a1", "Codex · pro"),
                ("Cursor", "Cursor"),
                ("Cursor/a1", "Cursor · pro"),
                ("own-1", "Codex 2"),
            ]
        );
        // Another account of OpenCode asks before it acts, too.
        assert!(agents[1].env.contains_key("OPENCODE_CONFIG_CONTENT"));
        assert!(agents[2].folder.is_none());
        let folder = home.path().join("codex-pro");
        assert_eq!(agents[3].folder, Some(("CODEX_HOME", folder.clone())));
        let command = agents[3].command(&folders);
        assert!(folder.is_dir(), "made for it");
        let set = |name: &str| command.get_envs().find(|(k, _)| *k == name).unwrap().1;
        assert_eq!(set("CODEX_HOME"), Some(folder.as_os_str()));
        assert_eq!(set("ALL"), Some("1".as_ref()));
        // The variables of the account come after those of the AI.
        assert!(agents[5].folder.is_none() && agents[5].env["A"] == "1");
        assert_eq!(agents[6].command[1..], ["acp"]);

        // The usual account is hidden, the other stays.
        let codex = configs.get_mut("Codex").unwrap();
        codex.change(&usual(), "", |p| p.off = true);
        let agents = detect(&folders, home.path(), &configs);
        assert!(agents[2].off && !agents[3].off);
    }
}
