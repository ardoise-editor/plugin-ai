//! What an agent says, put in the words of the panel. Nothing here runs
//! anything: it can be checked alone.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::agent::{Choice, Diff, Event, Kind, Progress, Request, Session, Slash, Todo, ToolUse};
use crate::pictures::Picture;

pub const VERSION: u64 = 1;
pub const AUTH_REQUIRED: i64 = -32000;
pub const UNKNOWN_METHOD: i64 = -32601;
/// The agent ended before it answered (a code of the plugin).
pub const GONE: i64 = 1;

/// A request that failed.
#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub code: i64,
    pub message: String,
}

impl Failure {
    pub fn read(error: &Value) -> Failure {
        let mut message = error["message"].as_str().unwrap_or_default().to_string();
        // Many say what went wrong there only.
        let more = match &error["data"] {
            Value::String(text) => Some(text.as_str()),
            data => data["details"].as_str().or(data["message"].as_str()),
        };
        if let Some(more) = more.filter(|m| !m.is_empty() && *m != message) {
            message = format!("{message}: {more}");
        }
        Failure {
            code: error["code"].as_i64().unwrap_or_default(),
            message,
        }
    }
}

/// A way to log in the agent offers.
#[derive(Debug, Clone, PartialEq)]
pub struct Login {
    pub id: String,
    pub name: String,
    pub description: String,
}

/// What an agent says of itself when it is connected to.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct About {
    pub version: u64,
    pub load: bool,
    pub resume: bool,
    pub list: bool,
    pub close: bool,
    pub delete: bool,
    /// It sees pictures.
    pub image: bool,
    pub logins: Vec<Login>,
}

/// The agent reads, writes and runs by itself: the plugin offers it nothing.
pub fn initialize() -> Value {
    json!({"protocolVersion": VERSION, "clientCapabilities": {},
           "clientInfo": {"name": "ardoise", "title": "Ardoise Editor",
                          "version": env!("CARGO_PKG_VERSION")}})
}

impl About {
    pub fn read(v: &Value) -> About {
        let can = &v["agentCapabilities"];
        let session = |key: &str| !can["sessionCapabilities"][key].is_null();
        let said = |m: &Value, key: &str| m[key].as_str().unwrap_or_default().to_string();
        About {
            version: v["protocolVersion"].as_u64().unwrap_or_default(),
            load: can["loadSession"] == true,
            resume: session("resume"),
            list: session("list"),
            close: session("close"),
            delete: session("delete"),
            image: can["promptCapabilities"]["image"] == true,
            logins: v["authMethods"]
                .as_array()
                .into_iter()
                .flatten()
                // Another type is done in another way than by asking it.
                .filter(|m| m["type"].as_str().is_none_or(|t| t == "agent"))
                .map(|m| Login {
                    id: said(m, "id"),
                    name: said(m, "name"),
                    description: said(m, "description"),
                })
                .collect(),
        }
    }
}

/// A choice the agent offers for a conversation: its model, its mode…
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Setting {
    pub id: String,
    pub name: String,
    pub category: String,
    pub current: String,
    /// The values and how each is named. No two names are the same.
    pub values: Vec<(String, String)>,
    /// The older way to say the modes: it is set otherwise.
    #[serde(default)]
    pub legacy: bool,
}

impl Setting {
    pub fn label(&self) -> Option<String> {
        self.values
            .iter()
            .find(|(value, _)| *value == self.current)
            .map(|(_, label)| label.clone())
    }

    pub fn value(&self, label: &str) -> Option<String> {
        self.values
            .iter()
            .find(|(_, l)| l == label)
            .map(|(value, _)| value.clone())
    }
}

/// Names each value; two of the same name are told apart by their value.
pub fn named(values: Vec<(String, String)>) -> Vec<(String, String)> {
    let names: Vec<String> = values.iter().map(|(_, n)| n.clone()).collect();
    values
        .into_iter()
        .map(|(value, name)| {
            let twice = names.iter().filter(|n| **n == name).count() > 1;
            let name = if twice || name.is_empty() {
                format!("{name} ({value})").trim().to_string()
            } else {
                name
            };
            (value, name)
        })
        .collect()
}

/// The choices in the answer to a conversation opened (none: it says
/// nothing of them).
pub fn settings(v: &Value) -> Option<Vec<Setting>> {
    let said = |v: &Value, key: &str| v[key].as_str().unwrap_or_default().to_string();
    if let Some(options) = v["configOptions"].as_array() {
        let read = |o: &Value| {
            let mut values = Vec::new();
            for choice in o["options"].as_array()? {
                // A group of values, or a value.
                match choice["options"].as_array() {
                    Some(group) => {
                        values.extend(group.iter().map(|c| (said(c, "value"), said(c, "name"))));
                    }
                    None => values.push((said(choice, "value"), said(choice, "name"))),
                }
            }
            (o["type"] == "select").then(|| Setting {
                id: said(o, "id"),
                name: said(o, "name"),
                category: said(o, "category"),
                current: said(o, "currentValue"),
                values: named(values),
                legacy: false,
            })
        };
        return Some(options.iter().filter_map(read).collect());
    }
    let modes = v["modes"]["availableModes"].as_array()?;
    Some(vec![Setting {
        id: "mode".into(),
        name: "Mode".into(),
        category: "mode".into(),
        current: said(&v["modes"], "currentModeId"),
        values: named(
            modes
                .iter()
                .map(|m| (said(m, "id"), said(m, "name")))
                .collect(),
        ),
        legacy: true,
    }])
}

/// `2026-12-08T11:15:30.458Z`, or with an offset (`+01:00`).
fn time(text: &str) -> Option<SystemTime> {
    let number = |from: usize, to: usize| text.get(from..to)?.parse::<i64>().ok();
    let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
    let (hour, minute, second) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
    let rest = text
        .get(19..)?
        .trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let offset = match rest.chars().next() {
        Some(sign @ ('+' | '-')) => {
            let hours = rest.get(1..3)?.parse::<i64>().ok()?;
            let minutes = rest.get(4..6).and_then(|m| m.parse::<i64>().ok());
            let seconds = hours * 3600 + minutes.unwrap_or(0) * 60;
            if sign == '+' {
                seconds
            } else {
                -seconds
            }
        }
        _ => 0,
    };
    // The days since 1970, the year beginning in March.
    let (y, m) = if month > 2 {
        (year, month - 3)
    } else {
        (year - 1, month + 9)
    };
    let days =
        365 * y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + (153 * m + 2) / 5 + day
            - 1
            - 719_468;
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second - offset;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(u64::try_from(seconds).ok()?))
}

/// A page of the conversations an agent keeps.
pub fn sessions(v: &Value) -> Vec<Session> {
    v["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            let id = s["sessionId"].as_str()?.to_string();
            let title = s["title"].as_str().unwrap_or_default();
            Some(Session {
                folder: PathBuf::from(s["cwd"].as_str()?),
                title: title.split_whitespace().collect::<Vec<_>>().join(" "),
                modified: s["updatedAt"]
                    .as_str()
                    .and_then(time)
                    .unwrap_or(SystemTime::UNIX_EPOCH),
                file: None,
                id,
            })
        })
        .collect()
}

/// What the user says. A picture is sent to an agent that sees them, and
/// named to another one.
pub fn prompt(text: &str, pictures: &[(PathBuf, Picture)], sees: bool) -> Value {
    let mut blocks = Vec::new();
    for (path, picture) in pictures {
        blocks.push(if sees {
            json!({"type": "image", "mimeType": picture.media, "data": picture.data})
        } else {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            json!({"type": "resource_link", "uri": address(path), "name": name,
                   "mimeType": picture.media})
        });
    }
    if !text.is_empty() {
        blocks.push(json!({"type": "text", "text": text}));
    }
    Value::Array(blocks)
}

/// `file:///a%20b`.
fn address(path: &Path) -> String {
    let mut address = String::from("file://");
    for b in path.display().to_string().bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            address.push(b as char);
        } else {
            address.push_str(&format!("%{b:02X}"));
        }
    }
    address
}

/// The commands an update says the agent has.
pub fn commands(update: &Value) -> Vec<Slash> {
    let said = |c: &Value, key: &str| c[key].as_str().unwrap_or_default().to_string();
    let commands = update["availableCommands"].as_array().into_iter().flatten();
    commands
        .map(|c| Slash {
            name: said(c, "name").trim_start_matches('/').to_string(),
            about: said(c, "description"),
            hint: said(&c["input"], "hint"),
        })
        .collect()
}

/// The answer to a permission: the choice picked (none: cancelled).
pub fn outcome(choice: Option<&str>) -> Value {
    match choice {
        Some(id) => json!({"outcome": {"outcome": "selected", "optionId": id}}),
        None => json!({"outcome": {"outcome": "cancelled"}}),
    }
}

/// A tool of the conversation, with all that was said of it.
#[derive(Debug, Default)]
struct Tool {
    tool: ToolUse,
    /// The text it gave.
    text: String,
    diffs: Vec<Diff>,
    /// The files it is about.
    places: Vec<PathBuf>,
    over: bool,
}

/// Reads the updates of a conversation, in their order.
#[derive(Debug, Default)]
pub struct Reader {
    tools: BTreeMap<String, Tool>,
    /// The message being written, when the agent names them.
    message: Option<String>,
    /// Whether the last piece was of the user.
    user: bool,
}

impl Reader {
    /// What an update says; `past`: of a conversation read back.
    pub fn update(&mut self, v: &Value, folder: &Path, past: bool) -> Vec<Event> {
        let text = v["content"]["text"].as_str().unwrap_or_default();
        match v["sessionUpdate"].as_str().unwrap_or_default() {
            "agent_message_chunk" => {
                let mut events = Vec::new();
                if self.another(v) || self.user {
                    events.push(Event::Settled);
                }
                self.user = false;
                if !text.is_empty() {
                    events.push(Event::Delta(text.to_string()));
                }
                events
            }
            "agent_thought_chunk" => {
                let mut events = Vec::new();
                if self.another(v) {
                    events.push(Event::Settled);
                }
                self.user = false;
                if !text.is_empty() {
                    events.push(Event::Thinking(text.to_string()));
                }
                events
            }
            // What is said now is already shown: some repeat it.
            "user_message_chunk" if past => {
                let content = &v["content"];
                let picture = content["data"]
                    .as_str()
                    .filter(|_| content["type"] == "image")
                    .map(|data| Picture {
                        media: content["mimeType"].as_str().unwrap_or_default().into(),
                        data: data.into(),
                    });
                if text.is_empty() && picture.is_none() {
                    return Vec::new();
                }
                let new = self.another(v) || !self.user;
                self.user = true;
                vec![Event::UserPiece {
                    text: text.to_string(),
                    picture,
                    new,
                }]
            }
            "plan" => {
                let entries = v["entries"].as_array().into_iter().flatten();
                let todo = |(i, e): (usize, &Value)| Todo {
                    id: i.to_string(),
                    text: e["content"].as_str().unwrap_or_default().into(),
                    progress: Progress::read(e["status"].as_str().unwrap_or_default()),
                };
                vec![Event::Todos(entries.enumerate().map(todo).collect())]
            }
            "tool_call" | "tool_call_update" => {
                self.user = false;
                self.tool(v, folder)
            }
            "usage_update" => match (v["used"].as_u64(), v["size"].as_u64()) {
                (Some(context), Some(window)) => vec![Event::Usage {
                    context,
                    window,
                    cost: v["cost"]["amount"]
                        .as_f64()
                        .filter(|_| v["cost"]["currency"] == "USD"),
                }],
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    /// Whether a piece is of another message than the one before.
    fn another(&mut self, v: &Value) -> bool {
        let id = v["messageId"].as_str().map(str::to_string);
        let another = id.is_some() && self.message.is_some() && id != self.message;
        if id.is_some() {
            self.message = id;
        }
        another
    }

    fn tool(&mut self, v: &Value, folder: &Path) -> Vec<Event> {
        let Some(id) = v["toolCallId"].as_str() else {
            return Vec::new();
        };
        let kept = self.tools.entry(id.to_string()).or_default();
        if kept.over {
            return Vec::new();
        }
        let tool = &mut kept.tool;
        tool.id = id.to_string();
        if let Some(kind) = v["kind"].as_str() {
            tool.kind = match kind {
                "execute" => Kind::Command,
                "edit" => Kind::Write,
                _ => Kind::Other,
            };
            if tool.name.is_empty() {
                tool.name = kind.to_string();
            }
        }
        if let Some(name) = v["name"].as_str().filter(|n| !n.is_empty()) {
            tool.name = name.to_string();
        }
        if let Some(title) = v["title"].as_str() {
            tool.title = title.to_string();
        }
        if tool.name.is_empty() {
            tool.name = "tool".into();
        }
        if !v["rawInput"].is_null() {
            tool.input = v["rawInput"].clone();
        }
        if let Some(places) = v["locations"].as_array() {
            kept.places = places
                .iter()
                .filter_map(|p| p["path"].as_str())
                .map(|p| folder.join(p))
                .collect();
        }
        if let Some(content) = v["content"].as_array() {
            kept.text = content
                .iter()
                .filter_map(|c| c["content"]["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let diffs: Vec<Diff> = content
                .iter()
                .filter(|c| c["type"] == "diff")
                .filter_map(|c| {
                    Some(Diff {
                        path: folder.join(c["path"].as_str()?),
                        old: c["oldText"].as_str().map(str::to_string),
                        new: c["newText"].as_str()?.to_string(),
                    })
                })
                .collect();
            // Some say it before it is done only.
            if !diffs.is_empty() {
                kept.diffs = diffs;
            }
        }
        let mut events = vec![Event::Tool(kept.tool.clone())];
        let status = v["status"].as_str().unwrap_or_default();
        if matches!(status, "completed" | "failed") {
            kept.over = true;
            events.push(Event::ToolResult {
                id: id.to_string(),
                error: status == "failed",
                text: kept.text.clone(),
                data: match (&kept.tool.kind, kept.places.first()) {
                    // Without what it changed: at least where.
                    (Kind::Write, Some(place)) => json!({"filePath": place}),
                    _ => Value::Null,
                },
                diffs: kept.diffs.clone(),
            });
        }
        events
    }

    /// A permission asked: what is said of the tool, then the question.
    pub fn ask(&mut self, id: String, params: &Value, folder: &Path) -> Vec<Event> {
        let call = &params["toolCall"];
        let mut events = self.tool(call, folder);
        let kept = call["toolCallId"].as_str().and_then(|t| self.tools.get(t));
        let said = |v: &Value, key: &str| v[key].as_str().unwrap_or_default().to_string();
        let mut request = Request {
            id,
            choices: params["options"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|o| Choice {
                    id: said(o, "optionId"),
                    name: said(o, "name"),
                    kind: said(o, "kind"),
                })
                .collect(),
            ..Request::default()
        };
        if let Some(kept) = kept {
            request.tool = kept.tool.clone();
            request.diffs.clone_from(&kept.diffs);
            request.description.clone_from(&kept.text);
            if request.tool.input.is_null() && !kept.places.is_empty() {
                request.tool.input = json!({"files": kept.places});
            }
        }
        events.push(Event::Ask(Box::new(request)));
        events
    }

    /// The turn is over: what still runs will not end.
    pub fn close(&mut self, why: &str) -> Vec<Event> {
        self.message = None;
        self.tools
            .values_mut()
            .filter(|t| !t.over)
            .map(|t| {
                t.over = true;
                Event::ToolResult {
                    id: t.tool.id.clone(),
                    error: true,
                    text: why.to_string(),
                    data: Value::Null,
                    diffs: Vec::new(),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(reader: &mut Reader, update: Value) -> Vec<Event> {
        reader.update(&update, Path::new("/p"), false)
    }

    #[test]
    fn an_agent_says_what_it_can_do() {
        let about = About::read(&json!({"protocolVersion": 1,
            "agentCapabilities": {"loadSession": true, "sessionCapabilities": {"list": {}, "close": null}},
            "authMethods": [{"id": "a", "name": "Log in"}, {"id": "t", "name": "T", "type": "terminal"}]}));
        assert!(about.load && about.list && !about.close && !about.resume);
        assert_eq!(about.logins.len(), 1);
        let failure = Failure::read(
            &json!({"code": -32000, "message": "Authentication required", "data": {"details": "no key"}}),
        );
        assert!(failure.asks_login());
        assert_eq!(failure.message, "Authentication required: no key");
    }

    #[test]
    fn its_models_and_modes_are_read() {
        let options = settings(&json!({"modes": {}, "configOptions": [
            {"id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": "b",
             "options": [{"group": "g", "name": "G", "options": [{"value": "a", "name": "Same"}]},
                         {"value": "b", "name": "Same"}, {"value": "c", "name": "C"}]},
            {"id": "x", "type": "boolean", "currentValue": true}]}))
        .unwrap();
        assert_eq!(options.len(), 1);
        assert_eq!(options[0].label().as_deref(), Some("Same (b)"));
        assert_eq!(options[0].value("Same (a)").as_deref(), Some("a"));
        assert_eq!(options[0].value("C").as_deref(), Some("c"));
        let modes = settings(&json!({"modes": {"currentModeId": "ask",
            "availableModes": [{"id": "ask", "name": "Ask"}]}}))
        .unwrap();
        assert!(modes[0].legacy);
        assert_eq!(modes[0].label().as_deref(), Some("Ask"));
        assert_eq!(settings(&json!({"sessionId": "s"})), None);
    }

    #[test]
    fn its_conversations_are_listed_with_their_time() {
        let listed = sessions(&json!({"sessions": [
            {"sessionId": "s", "cwd": "/p", "title": "A\n b", "updatedAt": "2026-12-08T11:15:30.458Z"},
            {"sessionId": "t", "cwd": "/p", "updatedAt": "2026-12-08T12:15:30+01:00"},
            {"sessionId": "u", "cwd": "/p"}, {"cwd": "/p"}]}));
        let at = |i: usize| {
            listed[i]
                .modified
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_secs()
        };
        assert_eq!(listed.len(), 3);
        assert_eq!((at(0), at(1), at(2)), (1_796_728_530, 1_796_728_530, 0));
        assert_eq!(listed[0].title, "A b");
        assert_eq!(time("2000-03-01T00:00:00Z"), time("2000-02-29T24:00:00Z"));
        assert_eq!(time("soon"), None);
    }

    #[test]
    fn messages_are_told_apart() {
        let mut reader = Reader::default();
        let piece = |kind: &str, id: &str, text: &str| json!({"sessionUpdate": kind, "messageId": id, "content": {"type": "text", "text": text}});
        let delta = |t: &str| Event::Delta(t.into());
        assert_eq!(
            read(&mut reader, piece("agent_message_chunk", "1", "a")),
            [delta("a")]
        );
        assert_eq!(
            read(&mut reader, piece("agent_message_chunk", "1", "b")),
            [delta("b")]
        );
        assert_eq!(
            read(&mut reader, piece("agent_message_chunk", "2", "c")),
            [Event::Settled, delta("c")]
        );
        assert!(read(&mut reader, piece("user_message_chunk", "3", "me")).is_empty());
        assert!(matches!(
            &read(&mut reader, piece("agent_thought_chunk", "4", "hm"))[..],
            [Event::Settled, Event::Thinking(said)] if said == "hm"
        ));
        let past = |r: &mut Reader, id: &str| {
            let events = r.update(&piece("user_message_chunk", id, "x"), Path::new("/p"), true);
            matches!(events[..], [Event::UserPiece { new: true, .. }])
        };
        assert!(past(&mut reader, "5"));
        assert!(!past(&mut reader, "5"));
        assert!(past(&mut reader, "6"));
    }

    /// As OpenCode 2.4.6 says an edit it asks for.
    #[test]
    fn a_tool_is_followed_until_it_ends_once() {
        let mut reader = Reader::default();
        let first = read(
            &mut reader,
            json!({"sessionUpdate": "tool_call", "toolCallId": "t",
            "name": "edit", "title": "edit", "kind": "edit", "status": "pending", "locations": [], "rawInput": {}}),
        );
        assert!(
            matches!(&first[..], [Event::Tool(t)] if t.kind == Kind::Write && t.name == "edit")
        );
        let asked = reader.ask(
            "p1".into(),
            &json!({"toolCall": {"toolCallId": "t", "title": "/p/a",
            "rawInput": {"path": "/p/a"},
            "content": [{"type": "diff", "path": "a", "oldText": "x", "newText": "y"}]},
            "options": [{"optionId": "once", "kind": "allow_once", "name": "Allow once"}]}),
            Path::new("/p"),
        );
        let [Event::Tool(_), Event::Ask(request)] = &asked[..] else {
            panic!("{asked:?}")
        };
        assert_eq!(request.tool.name, "edit");
        assert_eq!(request.diffs[0].path, Path::new("/p/a"));
        assert_eq!(request.choices[0].id, "once");
        let end = json!({"sessionUpdate": "tool_call_update", "toolCallId": "t", "status": "completed",
            "content": [{"type": "content", "content": {"type": "text", "text": "ok"}}]});
        let done = read(&mut reader, end.clone());
        assert!(
            matches!(&done[1], Event::ToolResult { error: false, text, diffs, .. } if text == "ok" && diffs.len() == 1),
            "{done:?}"
        );
        assert!(read(&mut reader, end).is_empty(), "once");
        assert!(reader.close("gone").is_empty());
        read(
            &mut reader,
            json!({"sessionUpdate": "tool_call", "toolCallId": "u", "kind": "execute",
            "title": "ls", "rawInput": {"command": ["ls", "-l"]}}),
        );
        assert_eq!(reader.tools["u"].tool.command().as_deref(), Some("ls -l"));
        assert_eq!(reader.close("gone").len(), 1);
    }

    #[test]
    fn a_permission_is_answered_with_what_was_offered() {
        assert_eq!(outcome(Some("once"))["outcome"]["optionId"], "once");
        assert_eq!(outcome(None)["outcome"]["outcome"], "cancelled");
        assert_eq!(initialize()["protocolVersion"], 1);
    }

    #[test]
    fn the_plan_the_commands_and_the_pictures_are_put_in_our_words() {
        let mut reader = Reader::default();
        let plan = json!({"sessionUpdate": "plan", "entries": [
            {"content": "A", "priority": "high", "status": "completed"},
            {"content": "B", "priority": "low", "status": "in_progress"}]});
        let events = read(&mut reader, plan);
        let [Event::Todos(todos)] = &events[..] else {
            panic!("{events:?}");
        };
        assert_eq!(
            (todos[1].text.as_str(), todos[1].progress),
            ("B", Progress::Doing)
        );
        let update = json!({"availableCommands": [
            {"name": "/init", "description": "Begin", "input": {"hint": "where"}}, {"name": "x"}]});
        let found = commands(&update);
        assert_eq!(
            (found[0].name.as_str(), found[0].hint.as_str()),
            ("init", "where")
        );
        let picture = Picture {
            media: "image/png".into(),
            data: "aGk=".into(),
        };
        let seen = [(PathBuf::from("/a b/é.png"), picture.clone())];
        let sent = prompt("See", &seen, true);
        assert_eq!(
            sent[0],
            json!({"type": "image", "mimeType": "image/png", "data": "aGk="})
        );
        assert_eq!(sent[1]["text"], "See");
        // It does not see them: it is told where it is.
        assert_eq!(
            prompt("", &seen, false)[0]["uri"],
            "file:///a%20b/%C3%A9.png"
        );
        let past = json!({"sessionUpdate": "user_message_chunk", "content": sent[0]});
        let events = reader.update(&past, Path::new("/p"), true);
        assert!(
            matches!(&events[..], [Event::UserPiece { picture: Some(p), .. }] if *p == picture)
        );
    }
}
