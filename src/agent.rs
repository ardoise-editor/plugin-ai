//! What the panel knows of an assistant, whichever it is: what it says, the
//! tools it uses and what it asks. Claude Code (`claude`) and the agents that
//! speak the Agent Client Protocol (`acp`) are put in these words.

use std::path::PathBuf;
use std::time::SystemTime;

use serde_json::Value;

use crate::acp::agents::AcpAgent;
use crate::claude::accounts::{Account, STANDARD};
use crate::claude::protocol::Mode;
use crate::pictures::Picture;

/// Who the conversation is with: an account of Claude Code, or another agent.
#[derive(Debug, Clone, PartialEq)]
pub enum Agent {
    Claude(Account),
    Acp(AcpAgent),
}

impl Agent {
    /// What the settings keep to find it again.
    pub fn key(&self) -> String {
        match self {
            Agent::Claude(account) => account.name.clone(),
            Agent::Acp(agent) => format!("acp:{}", agent.id),
        }
    }

    /// How the list names it. No two are the same.
    pub fn label(&self) -> String {
        match self {
            Agent::Claude(account) if account.standard && account.name == STANDARD => {
                "Claude".into()
            }
            Agent::Claude(account) => format!("Claude · {}", account.name),
            Agent::Acp(agent) => agent.name.clone(),
        }
    }

    /// Whether it is started the same way, as the same account.
    pub fn same(&self, other: &Agent) -> bool {
        match (self, other) {
            (Agent::Claude(a), Agent::Claude(b)) => {
                (&a.dir, a.program(), &a.env) == (&b.dir, b.program(), &b.env)
            }
            (Agent::Acp(a), Agent::Acp(b)) => {
                (&a.id, &a.command, &a.env, &a.folder) == (&b.id, &b.command, &b.env, &b.folder)
            }
            _ => false,
        }
    }

    /// Its name in a sentence.
    pub fn name(&self) -> &str {
        match self {
            Agent::Claude(_) => "Claude",
            Agent::Acp(agent) => &agent.name,
        }
    }
}

/// What a tool does, as far as the plugin follows it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Kind {
    /// Runs a command, which may write anything.
    Command,
    /// Writes files itself.
    Write,
    #[default]
    Other,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolUse {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    /// What the agent says of it, if it does.
    pub title: String,
    pub input: Value,
}

impl ToolUse {
    /// The command it runs: a line, or words.
    pub fn command(&self) -> Option<String> {
        match &self.input["command"] {
            Value::String(line) => Some(line.clone()),
            Value::Array(words) => Some(
                words
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            _ => None,
        }
    }
}

/// A change of a file as an agent says it: the whole file, or a piece of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Diff {
    pub path: PathBuf,
    /// None: the file is made.
    pub old: Option<String>,
    pub new: String,
}

/// An answer the agent offers to what it asks.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub id: String,
    pub name: String,
    /// `allow_once`, `allow_always`, `reject_once` or `reject_always`.
    pub kind: String,
}

/// A permission asked: a tool that waits.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Request {
    pub id: String,
    pub tool: ToolUse,
    pub description: String,
    /// What would not be asked again, as Claude Code offers it.
    pub suggestions: Vec<Value>,
    /// The answers offered by another agent than Claude Code.
    pub choices: Vec<Choice>,
    /// What it would change, when the agent says it.
    pub diffs: Vec<Diff>,
}

/// How far a thing to do is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Progress {
    #[default]
    Todo,
    Doing,
    Done,
}

impl Progress {
    /// As Claude Code and the other agents say it.
    pub fn read(status: &str) -> Progress {
        match status {
            "in_progress" => Progress::Doing,
            "completed" => Progress::Done,
            _ => Progress::Todo,
        }
    }
}

/// A thing to do, of the list the assistant keeps.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Todo {
    pub id: String,
    pub text: String,
    pub progress: Progress,
}

/// A command of the assistant: `/name`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Slash {
    pub name: String,
    pub about: String,
    /// What follows it.
    pub hint: String,
}

/// A model Claude Code offers.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Model {
    /// How it is asked for: an alias or an id.
    pub value: String,
    pub name: String,
    /// The id it stands for.
    pub id: String,
}

/// A window of the usage limits: how much is used (0 to 100) and when it
/// starts again (seconds since 1970).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Window {
    pub used_percentage: f64,
    pub resets_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Limits {
    pub five_hour: Option<Window>,
    pub seven_day: Option<Window>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Init {
        session: String,
        model: String,
        mode: Option<Mode>,
    },
    /// The permission mode changed.
    ModeChanged(Mode),
    /// What Claude Code offers here (none: as before).
    Offers {
        models: Option<Vec<Model>>,
        commands: Option<Vec<Slash>>,
    },
    /// A piece of the text being written.
    Delta(String),
    /// A piece of what it thinks.
    Thinking(String),
    /// The whole of what is to do.
    Todos(Vec<Todo>),
    /// The text being written is over: what comes next is another one.
    Settled,
    /// A piece of what the user said, in a conversation read back; `new`: it
    /// begins a message.
    UserPiece {
        text: String,
        picture: Option<Picture>,
        new: bool,
    },
    /// A whole block of an answer: a text, or tools to use. `side`: of an
    /// agent Claude started.
    Said {
        thought: Option<String>,
        text: Option<String>,
        tools: Vec<ToolUse>,
        /// The size of the conversation, in tokens.
        context: Option<u64>,
        side: bool,
    },
    /// A tool begins, or more is known of it.
    Tool(ToolUse),
    ToolResult {
        id: String,
        error: bool,
        text: String,
        /// What the tool of Claude gives besides its text (the file before
        /// its edit).
        data: Value,
        /// What it changed, as another agent says it.
        diffs: Vec<Diff>,
    },
    Ask(Box<Request>),
    AskCancelled(String),
    Limits(Limits),
    /// The size of the conversation and the most it may be, in tokens, and
    /// what all of it cost in dollars.
    Usage {
        context: u64,
        window: u64,
        cost: Option<f64>,
    },
    /// The end of a turn.
    Done {
        error: bool,
        text: String,
        cost: Option<f64>,
        context_window: Option<u64>,
    },
    /// A control request of the plugin was refused.
    Refused(String),
    /// A control request the plugin doesn't know: it must be answered.
    Unknown(String),
}

/// A past conversation, as the list shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub id: String,
    /// The folder it was held in: it is taken up again from there.
    pub folder: PathBuf,
    pub title: String,
    pub modified: SystemTime,
    /// Where Claude Code keeps it; another agent reads its own back.
    pub file: Option<PathBuf>,
}
