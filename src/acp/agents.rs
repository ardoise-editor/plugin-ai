//! The agents of this machine: those known whose program is found, and those
//! of `agents.json`. The plugin installs none and keeps no key: each logs in
//! by itself.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::claude::protocol::words;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AcpAgent {
    pub name: String,
    /// The program and its arguments.
    pub command: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Of `agents.json`: started as it is written there.
    #[serde(skip)]
    pub own: bool,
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
    /// The command that installs it, for the settings page.
    pub install: &'static str,
}

/// What the settings page says of an agent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Not offered in the chat.
    pub off: bool,
    /// Its program; empty: the one found.
    pub program: String,
    /// More arguments, typed on one line.
    pub args: String,
}

/// By the name of the agent.
pub type Configs = BTreeMap<String, Config>;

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
        install: "npm install -g --allow-scripts=opencode-ai opencode-ai",
    },
    Known {
        name: "Codex",
        program: "codex-acp",
        arguments: &[],
        env: &[],
        install: "npm install -g @agentclientprotocol/codex-acp",
    },
    Known {
        name: "Gemini",
        program: "gemini",
        arguments: &["--acp"],
        env: &[],
        install: "npm install -g @google/gemini-cli",
    },
    Known {
        name: "GitHub Copilot",
        program: "copilot",
        arguments: &["--acp"],
        env: &[],
        install: "npm install -g @github/copilot",
    },
    Known {
        name: "Mistral Vibe",
        program: "vibe-acp",
        arguments: &[],
        env: &[],
        install: "uv tool install --python 3.14 mistral-vibe",
    },
    Known {
        name: "Cursor",
        program: "cursor-agent",
        arguments: &["acp"],
        env: &[],
        install: "curl -fsS https://cursor.com/install | bash",
    },
    Known {
        name: "Qwen Code",
        program: "qwen",
        arguments: &["--acp"],
        env: &[],
        install: "npm install -g @qwen-code/qwen-code",
    },
    Known {
        name: "Kimi Code",
        program: "kimi",
        arguments: &["acp"],
        env: &[],
        install: "npm install -g --allow-scripts=@moonshot-ai/kimi-code @moonshot-ai/kimi-code",
    },
    Known {
        name: "Grok",
        program: "grok",
        arguments: &["agent", "stdio"],
        env: &[],
        install: "npm install -g --allow-scripts=@xai-official/grok @xai-official/grok",
    },
    Known {
        name: "goose",
        program: "goose",
        arguments: &["acp"],
        env: &[],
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

/// The agents known that are found, then those of `agents.json` (a name
/// already there is replaced). Those turned off are among them.
pub fn detect(folders: &[PathBuf], extra: Option<&str>, configs: &Configs) -> Vec<AcpAgent> {
    let mut agents: Vec<AcpAgent> = KNOWN
        .iter()
        .filter_map(|known| {
            let config = configs.get(known.name).cloned().unwrap_or_default();
            let program = if config.program.is_empty() {
                folders
                    .iter()
                    .map(|f| f.join(known.program))
                    .find(|p| p.is_file())?
            } else {
                // Not from the folder the plugin happens to run in.
                let chosen = PathBuf::from(&config.program);
                (chosen.is_absolute() && chosen.is_file()).then_some(chosen)?
            };
            let mut command = vec![program.to_str()?.to_string()];
            command.extend(known.arguments.iter().map(|a| a.to_string()));
            command.extend(words(&config.args));
            let env = known
                .env
                .iter()
                .filter(|(key, _)| std::env::var_os(key).is_none())
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            Some(AcpAgent {
                name: known.name.to_string(),
                command,
                env,
                own: false,
            })
        })
        .collect();
    let extra: Vec<AcpAgent> = extra
        .and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default();
    for mut agent in extra.into_iter().filter(|a| !a.command.is_empty()) {
        agent.own = true;
        match agents.iter_mut().find(|a| a.name == agent.name) {
            Some(old) => *old = agent,
            None => agents.push(agent),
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
        command
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let agents = detect(&folders, None, &Configs::new());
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
        let extra = r#"[{"name":"Gemini","command":["/g"],"env":{"A":"1"}},
                        {"name":"Mine","command":["/m","acp"]},{"name":"None","command":[]}]"#;
        let agents = detect(&folders, Some(extra), &Configs::new());
        assert_eq!(agents.len(), 3);
        assert_eq!(agents[1].env["A"], "1");
        assert_eq!(agents[2].command, ["/m", "acp"]);
        assert!(agents[1].own && !agents[0].own);
        assert!(detect(&[], Some("not json"), &Configs::new()).is_empty());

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
        let agents = detect(&[], None, &config(&mine));
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].command, [mine.to_str().unwrap(), "--a", "b c"]);
        assert!(detect(&[], None, &config(Path::new("/nowhere/codex"))).is_empty());
    }
}
