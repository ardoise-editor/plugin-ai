//! The conversation as the panel shows it, made from what the assistant
//! says. Nothing here runs anything: it can be checked alone.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde_json::Value;

use crate::acp::protocol::Login;
use crate::agent::{Diff, Event, Kind, Limits, Request, ToolUse};
use crate::claude::history::Past;
use crate::claude::protocol::Mode;

/// A question of the assistant with its choices, and what is picked.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Answers {
    /// By question: the choices ticked.
    pub picked: BTreeMap<usize, BTreeSet<usize>>,
    /// By question: an answer of the user's own.
    pub own: BTreeMap<usize, String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ToolState {
    Running,
    Done,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    User(String),
    Answer {
        text: String,
        /// Still being written.
        writing: bool,
    },
    Tool {
        tool: ToolUse,
        state: ToolState,
        /// Used by an agent the assistant started.
        side: bool,
    },
    /// A permission, a question or a plan that waits (`answer`: none).
    Ask {
        request: Request,
        answers: Answers,
        /// Why it is refused, as typed.
        why: String,
        answer: Option<String>,
    },
    /// The agent has to be logged in: what it says, and the ways it offers.
    Login {
        why: String,
        logins: Vec<Login>,
    },
    Error(String),
}

#[derive(Debug, Default)]
pub struct Chat {
    pub entries: Vec<Entry>,
    /// What was done and is shown in full, by where it begins.
    pub open: BTreeSet<usize>,
    /// The id of the conversation, once the assistant said it.
    pub session: Option<String>,
    /// The folder it is held in, once begun.
    pub folder: Option<PathBuf>,
    pub busy: bool,
    /// Asked to stop: asked again, it is ended.
    pub stopping: bool,
    pub model: String,
    /// The tokens it holds, and the most the model takes.
    pub context: u64,
    pub context_window: u64,
    /// What it cost, as the running `claude` says it, and before it.
    pub cost: f64,
    pub cost_before: f64,
}

/// What an event asks of the rest of the plugin.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// A command ended, well or not: it may have written before it failed.
    CommandEnded(String),
    /// A tool ended well: the files it may have changed.
    ToolDone {
        tool: ToolUse,
        data: Value,
        diffs: Vec<Diff>,
    },
    /// Something waits for the user.
    Waiting,
    Limits(Limits),
    ModeChanged(Mode),
    TurnEnded,
}

impl Chat {
    pub fn user(&mut self, text: &str) {
        self.entries.push(Entry::User(text.to_string()));
        self.busy = true;
    }

    fn tool_mut(&mut self, id: &str) -> Option<(&ToolUse, &mut ToolState)> {
        self.entries.iter_mut().rev().find_map(|e| match e {
            Entry::Tool { tool, state, .. } if tool.id == id => Some((&*tool, state)),
            _ => None,
        })
    }

    /// The text being written ends where it is.
    pub fn settle(&mut self) {
        for entry in &mut self.entries {
            if let Entry::Answer { writing, .. } = entry {
                *writing = false;
            }
        }
    }

    /// What waits can't be answered any more.
    pub fn cancel_asks(&mut self, why: &str, only: Option<&str>) {
        for entry in &mut self.entries {
            if let Entry::Ask {
                request, answer, ..
            } = entry
            {
                if answer.is_none() && only.is_none_or(|id| id == request.id) {
                    *answer = Some(why.to_string());
                }
            }
        }
    }

    pub fn pending(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| matches!(e, Entry::Ask { answer: None, .. }))
            .count()
    }

    pub fn apply(&mut self, event: Event, gone: &str) -> Vec<Effect> {
        match event {
            Event::Init {
                session,
                model,
                mode,
            } => {
                self.session = Some(session);
                self.model = model;
                return mode.map(Effect::ModeChanged).into_iter().collect();
            }
            Event::ModeChanged(mode) => return vec![Effect::ModeChanged(mode)],
            Event::Delta(piece) => match self.entries.last_mut() {
                Some(Entry::Answer {
                    text,
                    writing: true,
                }) => text.push_str(&piece),
                _ => self.entries.push(Entry::Answer {
                    text: piece,
                    writing: true,
                }),
            },
            Event::Settled => self.settle(),
            Event::UserPiece { text, new } => match self.entries.last_mut() {
                Some(Entry::User(said)) if !new => said.push_str(&text),
                _ => {
                    self.settle();
                    self.entries.push(Entry::User(text));
                }
            },
            Event::Tool(tool) => {
                let known = self.entries.iter_mut().rev().find_map(|e| match e {
                    Entry::Tool { tool: old, .. } if old.id == tool.id => Some(old),
                    _ => None,
                });
                match known {
                    Some(old) => *old = tool,
                    None => {
                        self.settle();
                        self.entries.push(Entry::Tool {
                            tool,
                            state: ToolState::Running,
                            side: false,
                        });
                    }
                }
            }
            Event::Usage {
                context,
                window,
                cost,
            } => {
                self.context = context;
                self.context_window = window;
                if let Some(cost) = cost {
                    // Of the whole conversation already.
                    self.cost_before = 0.0;
                    self.cost = cost;
                }
            }
            Event::Said {
                text,
                tools,
                context,
                side,
            } => {
                if let Some(context) = context {
                    self.context = context;
                }
                if let Some(whole) = text.filter(|_| !side) {
                    // The whole of what came piece by piece.
                    let open = self
                        .entries
                        .iter_mut()
                        .rev()
                        .find(|e| matches!(e, Entry::Answer { writing: true, .. }));
                    match open {
                        Some(Entry::Answer { text, writing }) => {
                            *text = whole;
                            *writing = false;
                        }
                        _ => self.entries.push(Entry::Answer {
                            text: whole,
                            writing: false,
                        }),
                    }
                }
                for tool in tools {
                    self.entries.push(Entry::Tool {
                        tool,
                        state: ToolState::Running,
                        side,
                    });
                }
            }
            Event::ToolResult {
                id,
                error,
                text,
                data,
                diffs,
            } => {
                if let Some((tool, state)) = self.tool_mut(&id) {
                    let tool = tool.clone();
                    let command = (tool.kind == Kind::Command).then(|| tool.id.clone());
                    if error {
                        *state = ToolState::Failed(text);
                        return command.map(Effect::CommandEnded).into_iter().collect();
                    }
                    *state = ToolState::Done;
                    return match command {
                        Some(id) => vec![Effect::CommandEnded(id)],
                        None => vec![Effect::ToolDone { tool, data, diffs }],
                    };
                }
            }
            Event::Ask(request) => {
                self.settle();
                self.entries.push(Entry::Ask {
                    request: *request,
                    answers: Answers::default(),
                    why: String::new(),
                    answer: None,
                });
                return vec![Effect::Waiting];
            }
            Event::AskCancelled(id) => self.cancel_asks(gone, Some(&id)),
            Event::Limits(limits) => return vec![Effect::Limits(limits)],
            Event::Done {
                error,
                text,
                cost,
                context_window,
            } => {
                // A command of Claude Code (`/cost`) answers here only.
                let said_nothing = matches!(self.entries.last(), Some(Entry::User(_)));
                self.settle();
                self.cancel_asks(gone, None);
                self.busy = false;
                self.stopping = false;
                if let Some(cost) = cost {
                    self.cost = cost;
                }
                if let Some(window) = context_window {
                    self.context_window = window;
                }
                if !text.is_empty() && error {
                    // Claude Code says it as an answer too: once is enough.
                    if matches!(self.entries.last(), Some(Entry::Answer { text: said, .. }) if said.trim() == text.trim())
                    {
                        self.entries.pop();
                    }
                    self.entries.push(if text.contains("/login") {
                        Entry::Login {
                            why: text,
                            logins: Vec::new(),
                        }
                    } else {
                        Entry::Error(text)
                    });
                } else if !text.is_empty() && said_nothing {
                    self.entries.push(Entry::Answer {
                        text,
                        writing: false,
                    });
                }
                return vec![Effect::TurnEnded];
            }
            Event::Refused(why) => self.entries.push(Entry::Error(why)),
            Event::Unknown(_) => {}
        }
        Vec::new()
    }

    /// The assistant ended: what ran will not end.
    pub fn ended(&mut self, gone: &str, why: Option<String>) {
        self.settle();
        self.cancel_asks(gone, None);
        for entry in &mut self.entries {
            if let Entry::Tool { state, .. } = entry {
                if *state == ToolState::Running {
                    *state = ToolState::Failed(gone.to_string());
                }
            }
        }
        if let Some(why) = why {
            self.entries.push(Entry::Error(why));
        }
        self.busy = false;
        self.stopping = false;
        // The next one counts its cost from nothing.
        self.cost_before += std::mem::take(&mut self.cost);
    }

    /// A past conversation, as it was.
    pub fn restore(&mut self, past: Vec<Past>) {
        for piece in past {
            match piece {
                Past::User(text) => self.entries.push(Entry::User(text)),
                Past::Claude(text) => self.entries.push(Entry::Answer {
                    text,
                    writing: false,
                }),
                Past::Tool(tool) => self.entries.push(Entry::Tool {
                    tool,
                    state: ToolState::Done,
                    side: false,
                }),
                Past::Failed(id) => {
                    if let Some((_, state)) = self.tool_mut(&id) {
                        *state = ToolState::Failed(String::new());
                    }
                }
            }
        }
    }

    pub fn total_cost(&self) -> f64 {
        self.cost_before + self.cost
    }
}

/// What a tool is about, in a line.
pub fn summary(tool: &ToolUse) -> String {
    let said = |key: &str| tool.input[key].as_str();
    let text = said("command")
        .or_else(|| said("file_path"))
        .or_else(|| said("notebook_path"))
        .or_else(|| said("pattern"))
        .or_else(|| said("url"))
        .or_else(|| said("query"))
        .or_else(|| said("description"))
        .or_else(|| said("skill"))
        .or_else(|| said("path"))
        // An agent that says nothing of what it gives the tool.
        .or_else(|| Some(tool.title.as_str()).filter(|t| *t != tool.name))
        .unwrap_or_default();
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > 90 {
        format!("{}…", line.chars().take(90).collect::<String>())
    } else {
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool(id: &str) -> ToolUse {
        crate::claude::protocol::tool(id, "Edit", &json!({"file_path": "/a/b.rs"}))
    }

    fn said(text: Option<&str>, tools: Vec<ToolUse>) -> Event {
        Event::Said {
            text: text.map(String::from),
            tools,
            context: Some(10),
            side: false,
        }
    }

    fn done(error: bool, text: &str) -> Event {
        Event::Done {
            error,
            text: text.into(),
            cost: Some(0.2),
            context_window: Some(100),
        }
    }

    #[test]
    fn an_answer_is_written_piece_by_piece_then_whole() {
        let mut chat = Chat::default();
        chat.user("hi");
        chat.apply(Event::Delta("Hel".into()), "gone");
        chat.apply(Event::Delta("lo".into()), "gone");
        chat.apply(said(Some("Hello!"), vec![tool("t")]), "gone");
        assert_eq!(
            chat.entries[1],
            Entry::Answer {
                text: "Hello!".into(),
                writing: false
            }
        );
        let result = Event::ToolResult {
            id: "t".into(),
            error: false,
            text: String::new(),
            data: json!({"a": 1}),
            diffs: Vec::new(),
        };
        assert!(matches!(
            chat.apply(result, "gone")[..],
            [Effect::ToolDone { .. }]
        ));
        assert_eq!(
            chat.apply(done(false, "Hello!"), "gone"),
            [Effect::TurnEnded]
        );
        assert_eq!(chat.entries.len(), 3, "the result repeats nothing");
        assert!(!chat.busy);
        assert_eq!((chat.context, chat.context_window), (10, 100));
    }

    #[test]
    fn what_waits_is_cancelled_when_claude_goes() {
        let mut chat = Chat::default();
        chat.user("go");
        chat.apply(said(None, vec![tool("t")]), "gone");
        let ask = Event::Ask(Box::new(Request {
            id: "r".into(),
            ..Request::default()
        }));
        assert_eq!(chat.apply(ask, "gone"), [Effect::Waiting]);
        assert_eq!(chat.pending(), 1);
        chat.cost = 1.0;
        chat.ended("gone", Some("crash".into()));
        assert_eq!(chat.pending(), 0);
        assert!(matches!(
            &chat.entries[1],
            Entry::Tool { state: ToolState::Failed(why), .. } if why == "gone"
        ));
        assert_eq!(chat.entries.last(), Some(&Entry::Error("crash".into())));
        assert_eq!(chat.total_cost(), 1.0);
    }

    #[test]
    fn a_command_answers_with_its_result_only_and_errors_show() {
        let mut chat = Chat::default();
        chat.user("/cost");
        chat.apply(done(false, "$0"), "gone");
        assert!(matches!(chat.entries.last(), Some(Entry::Answer { text, .. }) if text == "$0"));
        chat.user("x");
        chat.apply(done(true, "Not logged in"), "gone");
        assert_eq!(
            chat.entries.last(),
            Some(&Entry::Error("Not logged in".into()))
        );
        // Said twice by Claude Code: once here, with the way out.
        let why = "Not logged in · Please run /login";
        chat.user("y");
        chat.apply(said(Some(why), Vec::new()), "gone");
        chat.apply(done(true, why), "gone");
        let n = chat.entries.len();
        assert_eq!(chat.entries[n - 2], Entry::User("y".into()));
        assert!(matches!(&chat.entries[n - 1], Entry::Login { why: w, .. } if w == why));
    }

    #[test]
    fn what_another_agent_says_makes_the_same_conversation() {
        let mut chat = Chat::default();
        for (text, new) in [("Hel", true), ("lo", false), ("Again", true)] {
            let text = text.to_string();
            chat.apply(Event::UserPiece { text, new }, "gone");
        }
        assert_eq!(chat.entries[0], Entry::User("Hello".into()));
        chat.apply(Event::Delta("a".into()), "gone");
        chat.apply(Event::Tool(tool("t")), "gone");
        let mut more = tool("t");
        more.title = "Known now".into();
        chat.apply(Event::Tool(more.clone()), "gone");
        chat.apply(Event::Delta("b".into()), "gone");
        assert_eq!(chat.entries.len(), 5, "{:?}", chat.entries);
        assert!(matches!(
            &chat.entries[2],
            Entry::Answer { writing: false, .. }
        ));
        assert!(matches!(&chat.entries[3], Entry::Tool { tool, .. } if *tool == more));
        chat.cost_before = 3.0;
        let usage = Event::Usage {
            context: 5,
            window: 10,
            cost: Some(1.0),
        };
        chat.apply(usage, "gone");
        assert_eq!((chat.context, chat.total_cost()), (5, 1.0));
    }

    #[test]
    fn a_tool_is_said_in_a_line() {
        assert_eq!(summary(&tool("t")), "/a/b.rs");
        let long = ToolUse {
            input: json!({"command": format!("echo\n{}", "a".repeat(200))}),
            ..ToolUse::default()
        };
        assert_eq!(summary(&long).chars().count(), 91);
        let titled = ToolUse {
            name: "fetch".into(),
            title: "Reading the page".into(),
            ..ToolUse::default()
        };
        assert_eq!(summary(&titled), "Reading the page");
    }
}
