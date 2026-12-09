//! The conversation as the panel shows it, made from what the assistant
//! says. Nothing here runs anything: it can be checked alone.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::acp::protocol::Login;
use crate::agent::{Diff, Event, Kind, Limits, Model, Progress, Request, Slash, Todo, ToolUse};
use crate::claude::history::Past;
use crate::claude::protocol::Mode;

/// What the user says: words, pictures, or both.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Message {
    pub text: String,
    pub pictures: Vec<PathBuf>,
}

impl Message {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.pictures.is_empty()
    }
}

impl From<&str> for Message {
    fn from(text: &str) -> Message {
        Message {
            text: text.trim().into(),
            pictures: Vec::new(),
        }
    }
}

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
    User(Message),
    Answer {
        text: String,
        /// Still being written.
        writing: bool,
    },
    /// What the assistant thinks before it answers or acts.
    Thought {
        text: String,
        writing: bool,
    },
    Tool {
        tool: ToolUse,
        state: ToolState,
        /// What a command printed.
        output: String,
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
    /// The commands whose output is shown.
    pub outputs: BTreeSet<String>,
    /// What the assistant has to do, as it says it, and whether the list is
    /// shown (none: as `ui::todos_shown` says).
    pub todos: Vec<Todo>,
    pub todos_open: Option<bool>,
    /// The id of the conversation, once the assistant said it.
    pub session: Option<String>,
    /// The folder it is held in, once begun.
    pub folder: Option<PathBuf>,
    pub busy: bool,
    /// Asked to stop: asked again, it is ended.
    pub stopping: bool,
    pub model: String,
    /// The model the user picked since it began, as it is asked for.
    pub picked_model: Option<String>,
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
    Offers {
        models: Option<Vec<Model>>,
        commands: Option<Vec<Slash>>,
    },
    /// `failed`: not as the user asked.
    TurnEnded {
        failed: bool,
    },
}

/// The tools that keep the list of what is to do: it is shown instead.
pub fn is_list(tool: &ToolUse) -> bool {
    matches!(
        tool.name.as_str(),
        "TodoWrite" | "TaskCreate" | "TaskUpdate" | "TaskList" | "TaskGet"
    )
}

/// The most kept of what a command printed.
const OUTPUT: usize = 20_000;

/// What a command printed, to be read: without its colors, its beginning and
/// its end when it is long.
fn printed(text: &str) -> String {
    let mut plain = String::new();
    let mut chars = text.trim_end().chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' if chars.peek() == Some(&'[') => {
                chars.next();
                chars.by_ref().find(|c| ('@'..='~').contains(c));
            }
            // A line written again and again.
            '\r' if chars.peek() != Some(&'\n') => plain.push('\n'),
            '\r' => {}
            c => plain.push(c),
        }
    }
    let count = plain.chars().count();
    if count <= OUTPUT {
        return plain;
    }
    let start: String = plain.chars().take(OUTPUT / 4).collect();
    let end: String = plain.chars().skip(count - OUTPUT * 3 / 4).collect();
    format!("{start}\n…\n{end}")
}

impl Chat {
    pub fn user(&mut self, message: Message) {
        self.forget_done();
        self.entries.push(Entry::User(message));
        self.busy = true;
    }

    /// Nothing is left to do: the list is not shown any more.
    fn forget_done(&mut self) {
        if self.todos.iter().all(|t| t.progress == Progress::Done) {
            self.todos.clear();
            self.todos_open = None;
        }
    }

    fn tool_mut(&mut self, id: &str) -> Option<(&ToolUse, &mut ToolState, &mut String)> {
        self.entries.iter_mut().rev().find_map(|e| match e {
            Entry::Tool {
                tool,
                state,
                output,
                ..
            } if tool.id == id => Some((&*tool, state, output)),
            _ => None,
        })
    }

    /// A tool begins.
    fn use_tool(&mut self, tool: ToolUse, side: bool) {
        // An agent Claude started has a list of its own.
        if let Some(todos) = tool.input["todos"]
            .as_array()
            .filter(|_| tool.name == "TodoWrite" && !side)
        {
            self.todos = todos
                .iter()
                .enumerate()
                .map(|(i, t)| Todo {
                    id: i.to_string(),
                    text: t["content"].as_str().unwrap_or_default().into(),
                    progress: Progress::read(t["status"].as_str().unwrap_or_default()),
                })
                .collect();
        }
        self.entries.push(Entry::Tool {
            tool,
            state: ToolState::Running,
            output: String::new(),
            side,
        });
    }

    /// A tool ended: how, and what it printed. Returns it.
    fn tool_ended(&mut self, id: &str, error: bool, text: String, data: &Value) -> Option<ToolUse> {
        let (tool, state, output) = self.tool_mut(id)?;
        let tool = tool.clone();
        if tool.kind == Kind::Command {
            *output = printed(&text);
        }
        *state = if error {
            ToolState::Failed(text)
        } else {
            ToolState::Done
        };
        if !error {
            self.list_changed(&tool, data);
        }
        Some(tool)
    }

    /// What a tool of the list of things to do changed in it.
    fn list_changed(&mut self, tool: &ToolUse, data: &Value) {
        let said = |v: &Value, key: &str| v[key].as_str().map(str::to_string);
        match tool.name.as_str() {
            "TaskCreate" => {
                let task = &data["task"];
                let Some(id) = said(task, "id") else { return };
                if self.todos.iter().all(|t| t.id != id) {
                    self.todos.push(Todo {
                        id,
                        text: said(task, "subject")
                            .or_else(|| said(&tool.input, "subject"))
                            .unwrap_or_default(),
                        progress: Progress::Todo,
                    });
                }
            }
            "TaskUpdate" => {
                let id = said(&tool.input, "taskId").unwrap_or_default();
                let status = said(&tool.input, "status");
                if status.as_deref() == Some("deleted") {
                    self.todos.retain(|t| t.id != id);
                }
                if let Some(todo) = self.todos.iter_mut().find(|t| t.id == id) {
                    if let Some(status) = status {
                        todo.progress = Progress::read(&status);
                    }
                    if let Some(text) = said(&tool.input, "subject") {
                        todo.text = text;
                    }
                }
            }
            _ => {}
        }
    }

    /// The text being written ends where it is.
    pub fn settle(&mut self) {
        for entry in &mut self.entries {
            if let Entry::Answer { writing, .. } | Entry::Thought { writing, .. } = entry {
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
            Event::Offers { models, commands } => return vec![Effect::Offers { models, commands }],
            Event::Todos(todos) => self.todos = todos,
            Event::Thinking(piece) => match self.entries.last_mut() {
                Some(Entry::Thought {
                    text,
                    writing: true,
                }) => text.push_str(&piece),
                _ => {
                    self.settle();
                    self.entries.push(Entry::Thought {
                        text: piece,
                        writing: true,
                    });
                }
            },
            Event::Delta(piece) => match self.entries.last_mut() {
                Some(Entry::Answer {
                    text,
                    writing: true,
                }) => text.push_str(&piece),
                _ => {
                    self.settle();
                    self.entries.push(Entry::Answer {
                        text: piece,
                        writing: true,
                    });
                }
            },
            Event::Settled => self.settle(),
            // With a picture: it is written down first, by who reads it back.
            Event::UserPiece { text, new, .. } => self.past_piece(&text, None, new),
            Event::Tool(tool) => {
                let known = self.entries.iter_mut().rev().find_map(|e| match e {
                    Entry::Tool { tool: old, .. } if old.id == tool.id => Some(old),
                    _ => None,
                });
                match known {
                    Some(old) => *old = tool,
                    None => {
                        self.settle();
                        self.use_tool(tool, false);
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
                thought,
                text,
                tools,
                context,
                side,
            } => {
                if let Some(context) = context {
                    self.context = context;
                }
                if let Some(whole) = thought.filter(|_| !side) {
                    let open = self.entries.iter_mut().rev();
                    let mut open = open.filter_map(|e| match e {
                        Entry::Thought { text, writing } if *writing => Some((text, writing)),
                        _ => None,
                    });
                    if let Some((text, writing)) = open.next() {
                        *text = whole;
                        *writing = false;
                    } else {
                        self.entries.push(Entry::Thought {
                            text: whole,
                            writing: false,
                        });
                    }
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
                    self.use_tool(tool, side);
                }
            }
            Event::ToolResult {
                id,
                error,
                text,
                data,
                diffs,
            } => {
                if let Some(tool) = self.tool_ended(&id, error, text, &data) {
                    return match tool.kind {
                        Kind::Command => vec![Effect::CommandEnded(id)],
                        _ if error => Vec::new(),
                        _ => vec![Effect::ToolDone { tool, data, diffs }],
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
                let stopped = std::mem::take(&mut self.stopping);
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
                return vec![Effect::TurnEnded {
                    failed: error && !stopped,
                }];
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
    /// `data_dir`: where its pictures are written, to show them.
    pub fn restore(&mut self, past: Vec<Past>, data_dir: &Path) {
        for piece in past {
            match piece {
                Past::User { text, pictures } => {
                    let keep = |p| crate::pictures::keep(data_dir, p);
                    self.entries.push(Entry::User(Message {
                        text,
                        pictures: pictures.iter().filter_map(keep).collect(),
                    }));
                }
                Past::Claude(text) => self.entries.push(Entry::Answer {
                    text,
                    writing: false,
                }),
                Past::Thought(text) => self.entries.push(Entry::Thought {
                    text,
                    writing: false,
                }),
                Past::Tool(tool) => self.use_tool(tool, false),
                Past::Result {
                    id,
                    error,
                    text,
                    data,
                } => {
                    self.tool_ended(&id, error, text, &data);
                }
            }
        }
        // What was stopped ended too.
        for entry in &mut self.entries {
            if let Entry::Tool { state, .. } = entry {
                if *state == ToolState::Running {
                    *state = ToolState::Done;
                }
            }
        }
        self.forget_done();
    }

    /// A piece of what the user said in a conversation read back.
    pub fn past_piece(&mut self, text: &str, picture: Option<PathBuf>, new: bool) {
        if new || !matches!(self.entries.last(), Some(Entry::User(_))) {
            self.settle();
            self.entries.push(Entry::User(Message::default()));
        }
        if let Some(Entry::User(said)) = self.entries.last_mut() {
            said.text.push_str(text);
            said.pictures.extend(picture);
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
            thought: None,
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
        chat.user("hi".into());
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
            [Effect::TurnEnded { failed: false }]
        );
        assert_eq!(chat.entries.len(), 3, "the result repeats nothing");
        assert!(!chat.busy);
        assert_eq!((chat.context, chat.context_window), (10, 100));
    }

    #[test]
    fn what_waits_is_cancelled_when_claude_goes() {
        let mut chat = Chat::default();
        chat.user("go".into());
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
        chat.user("/cost".into());
        chat.apply(done(false, "$0"), "gone");
        assert!(matches!(chat.entries.last(), Some(Entry::Answer { text, .. }) if text == "$0"));
        chat.user("x".into());
        chat.apply(done(true, "Not logged in"), "gone");
        assert_eq!(
            chat.entries.last(),
            Some(&Entry::Error("Not logged in".into()))
        );
        // Said twice by Claude Code: once here, with the way out.
        let why = "Not logged in · Please run /login";
        chat.user("y".into());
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
            let piece = Event::UserPiece {
                text,
                picture: None,
                new,
            };
            chat.apply(piece, "gone");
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
    fn what_is_to_do_is_kept_as_the_tools_change_it() {
        let used =
            |id: &str, name: &str, input: Value| crate::claude::protocol::tool(id, name, &input);
        let mut chat = Chat::default();
        let mut run = |name: &str, input: Value, data: Value| {
            let tool = used(name, name, input);
            chat.apply(
                said(
                    None,
                    vec![ToolUse {
                        id: "t".into(),
                        ..tool
                    }],
                ),
                "gone",
            );
            let result = Event::ToolResult {
                id: "t".into(),
                error: false,
                text: String::new(),
                data,
                diffs: Vec::new(),
            };
            chat.apply(result, "gone");
            let todos = chat.todos.iter().map(|t| (t.text.clone(), t.progress));
            todos.collect::<Vec<_>>()
        };
        let made = |id: &str, text: &str| json!({"task": {"id": id, "subject": text}});
        run("TaskCreate", json!({"subject": "A"}), made("1", "A"));
        run("TaskCreate", json!({"subject": "B"}), made("2", "B"));
        let todos = run(
            "TaskUpdate",
            json!({"taskId": "1", "status": "in_progress"}),
            json!({}),
        );
        assert_eq!(
            todos,
            [("A".into(), Progress::Doing), ("B".into(), Progress::Todo)]
        );
        let todos = run(
            "TaskUpdate",
            json!({"taskId": "2", "status": "deleted"}),
            json!({}),
        );
        assert_eq!(todos.len(), 1);
        // As an older one does.
        let whole = json!({"todos": [{"content": "C", "status": "completed"}]});
        assert_eq!(
            run("TodoWrite", whole, json!({})),
            [("C".into(), Progress::Done)]
        );
        // All done: gone with what is asked next.
        chat.user("next".into());
        assert!(chat.todos.is_empty());
    }

    #[test]
    fn what_it_thinks_is_apart_from_what_it_says() {
        let mut chat = Chat::default();
        chat.user("hi".into());
        chat.apply(Event::Thinking("Let me ".into()), "gone");
        chat.apply(Event::Thinking("see".into()), "gone");
        chat.apply(Event::Delta("Yes".into()), "gone");
        let thought = |text: &str| Entry::Thought {
            text: text.into(),
            writing: false,
        };
        assert_eq!(chat.entries[1], thought("Let me see"));
        assert!(matches!(&chat.entries[2], Entry::Answer { text, writing: true } if text == "Yes"));
        chat.apply(Event::Thinking("Hm".into()), "gone");
        let whole = Event::Said {
            thought: Some("Hm, well".into()),
            text: None,
            tools: Vec::new(),
            context: None,
            side: false,
        };
        chat.apply(whole, "gone");
        assert_eq!(chat.entries[3], thought("Hm, well"));
        assert_eq!(chat.entries.len(), 4);
    }

    #[test]
    fn what_a_command_printed_is_kept_to_be_read() {
        assert_eq!(
            printed("\u{1b}[1;32mok\u{1b}[0m\r\n10%\r20%\n"),
            "ok\n10%\n20%"
        );
        let long = printed(&"line\n".repeat(100_000));
        assert!(long.chars().count() < OUTPUT + 10 && long.contains("\n…\n"));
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
