//! What `claude -p --input-format stream-json --output-format stream-json
//! --permission-prompt-tool stdio` says and hears: a JSON object a line.
//! Only what the panel shows or answers is read; the rest is left aside.

use serde_json::{json, Value};

use crate::agent::{Event, Kind, Limits, Model, Request, Slash, ToolUse, Window};
use crate::pictures::Picture;

/// How Claude asks before it acts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    /// Asks before each change and each command.
    #[default]
    Ask,
    AcceptEdits,
    Plan,
    Auto,
    DontAsk,
    /// `--dangerously-skip-permissions`: nothing is asked.
    Bypass,
}

impl Mode {
    pub const ALL: [Mode; 6] = [
        Mode::Ask,
        Mode::AcceptEdits,
        Mode::Plan,
        Mode::Auto,
        Mode::DontAsk,
        Mode::Bypass,
    ];

    /// Its name for `claude` and in what the plugin keeps.
    pub fn name(self) -> &'static str {
        match self {
            Mode::Ask => "default",
            Mode::AcceptEdits => "acceptEdits",
            Mode::Plan => "plan",
            Mode::Auto => "auto",
            Mode::DontAsk => "dontAsk",
            Mode::Bypass => "bypassPermissions",
        }
    }

    pub fn from_name(name: &str) -> Option<Mode> {
        // The command line calls the first one `manual` too.
        if name == "manual" {
            return Some(Mode::Ask);
        }
        Mode::ALL.into_iter().find(|m| m.name() == name)
    }

    /// The key of its words.
    pub fn key(self) -> &'static str {
        match self {
            Mode::Ask => "ai.mode_ask",
            Mode::AcceptEdits => "ai.mode_accept_edits",
            Mode::Plan => "ai.mode_plan",
            Mode::Auto => "ai.mode_auto",
            Mode::DontAsk => "ai.mode_dont_ask",
            Mode::Bypass => "ai.mode_bypass",
        }
    }
}

/// What it thinks is said too. An older `claude` refuses this argument.
pub const THINKING: &str = "--thinking-display";

/// The arguments of `claude` for a conversation, new or taken up again.
/// `thinks`: it knows how to say what it thinks.
pub fn arguments(
    mode: Mode,
    resume: Option<&str>,
    model: &str,
    thinks: bool,
    extra: &str,
) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        // What it asks comes to the plugin, and waits for its answer.
        "--permission-prompt-tool",
        "stdio",
        // The list of what is to do: not given to the latest models unless
        // it is asked for. The other tools stay.
        "--allowedTools=TaskCreate,TaskUpdate,TaskList,TaskGet",
    ]
    .map(String::from)
    .to_vec();
    if thinks {
        args.extend([THINKING.into(), "summarized".into()]);
    }
    if mode == Mode::Bypass {
        args.push("--dangerously-skip-permissions".into());
    } else {
        args.push("--permission-mode".into());
        args.push(mode.name().into());
    }
    if let Some(session) = resume {
        args.push("--resume".into());
        args.push(session.into());
    }
    if !model.trim().is_empty() {
        args.push("--model".into());
        args.push(model.trim().into());
    }
    args.extend(words(extra));
    args
}

/// Words typed on one line: those with spaces go between quotes.
pub fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (mut word, mut quote, mut any) = (String::new(), None::<char>, false);
    for c in line.chars() {
        match (c, quote) {
            ('"' | '\'', None) => {
                quote = Some(c);
                any = true;
            }
            (c, Some(q)) if c == q => quote = None,
            (c, None) if c.is_whitespace() => {
                if any {
                    out.push(std::mem::take(&mut word));
                    any = false;
                }
            }
            (c, _) => {
                word.push(c);
                any = true;
            }
        }
    }
    if any {
        out.push(word);
    }
    out
}

/// A tool Claude uses, with what the plugin has to know of it.
pub fn tool(id: &str, name: &str, input: &Value) -> ToolUse {
    ToolUse {
        id: id.into(),
        name: name.into(),
        kind: match name {
            "Bash" => Kind::Command,
            "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => Kind::Write,
            _ => Kind::Other,
        },
        title: String::new(),
        input: input.clone(),
    }
}

pub fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn window(value: &Value) -> Option<Window> {
    Some(Window {
        used_percentage: (value["utilization"].as_f64()? * 100.0).clamp(0.0, 100.0),
        resets_at: value["resetsAt"].as_i64().unwrap_or_default(),
    })
}

fn commands(v: &Value) -> Option<Vec<Slash>> {
    let said = |c: &Value, key: &str| c[key].as_str().unwrap_or_default().to_string();
    let read = |c: &Value| Slash {
        name: said(c, "name"),
        about: said(c, "description"),
        hint: said(c, "argumentHint"),
    };
    Some(v.as_array()?.iter().map(read).collect())
}

fn models(v: &Value) -> Option<Vec<Model>> {
    let said = |m: &Value, key: &str| m[key].as_str().unwrap_or_default().to_string();
    let read = |m: &Value| Model {
        value: said(m, "value"),
        name: said(m, "displayName"),
        id: said(m, "resolvedModel"),
    };
    let models: Vec<Model> = v.as_array()?.iter().map(read).collect();
    (!models.is_empty()).then_some(models)
}

/// What a line says (none: nothing the panel needs).
pub fn parse(line: &str) -> Vec<Event> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    let side = !v["parent_tool_use_id"].is_null();
    let said = |key: &str| v[key].as_str().unwrap_or_default().to_string();
    match v["type"].as_str().unwrap_or_default() {
        "system" => match v["subtype"].as_str().unwrap_or_default() {
            "init" => vec![Event::Init {
                session: said("session_id"),
                model: said("model"),
                mode: v["permissionMode"].as_str().and_then(Mode::from_name),
            }],
            "status" => v["permissionMode"]
                .as_str()
                .and_then(Mode::from_name)
                .map(Event::ModeChanged)
                .into_iter()
                .collect(),
            "commands_changed" => vec![Event::Offers {
                models: None,
                commands: commands(&v["commands"]),
            }],
            _ => Vec::new(),
        },
        "stream_event" if !side => {
            let delta = &v["event"]["delta"];
            let piece = |key: &str| {
                let piece = delta[key].as_str().filter(|p| !p.is_empty());
                piece.map(str::to_string)
            };
            let event = match delta["type"].as_str() {
                Some("text_delta") => piece("text").map(Event::Delta),
                Some("thinking_delta") => piece("thinking").map(Event::Thinking),
                _ => None,
            };
            event.into_iter().collect()
        }
        "assistant" => {
            let blocks = v["message"]["content"].as_array();
            let blocks = blocks.map(Vec::as_slice).unwrap_or_default();
            // The whole of the blocks of a kind.
            let whole = |kind: &str| {
                let blocks = blocks.iter().filter(|b| b["type"] == kind);
                let said: Vec<&str> = blocks.filter_map(|b| b[kind].as_str()).collect();
                (!said.is_empty()).then(|| said.join("\n"))
            };
            let tools = blocks
                .iter()
                .filter(|b| b["type"] == "tool_use")
                .map(|b| {
                    let said = |key: &str| b[key].as_str().unwrap_or_default();
                    tool(said("id"), said("name"), &b["input"])
                })
                .collect();
            let usage = &v["message"]["usage"];
            let context = usage["input_tokens"].as_u64().map(|input| {
                [
                    "cache_creation_input_tokens",
                    "cache_read_input_tokens",
                    "output_tokens",
                ]
                .iter()
                .filter_map(|k| usage[*k].as_u64())
                .sum::<u64>()
                    + input
            });
            vec![Event::Said {
                // Empty when it keeps it for itself.
                thought: whole("thinking").filter(|t| !t.trim().is_empty()),
                text: whole("text"),
                tools,
                context: context.filter(|_| !side),
                side,
            }]
        }
        "user" => v["message"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|b| b["type"] == "tool_result")
            .map(|b| Event::ToolResult {
                id: b["tool_use_id"].as_str().unwrap_or_default().into(),
                error: b["is_error"].as_bool().unwrap_or(false),
                text: text_of(&b["content"]),
                data: v["tool_use_result"].clone(),
                diffs: Vec::new(),
            })
            .collect(),
        "control_request" => {
            let r = &v["request"];
            let id = said("request_id");
            if r["subtype"] != "can_use_tool" {
                return vec![Event::Unknown(id)];
            }
            vec![Event::Ask(Box::new(Request {
                id,
                tool: tool(
                    r["tool_use_id"].as_str().unwrap_or_default(),
                    r["tool_name"].as_str().unwrap_or_default(),
                    &r["input"],
                ),
                description: r["description"].as_str().unwrap_or_default().into(),
                suggestions: r["permission_suggestions"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default(),
                choices: Vec::new(),
                diffs: Vec::new(),
            }))]
        }
        "control_cancel_request" => vec![Event::AskCancelled(said("request_id"))],
        "control_response" if v["response"]["subtype"] == "error" => vec![Event::Refused(
            v["response"]["error"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
        )],
        "control_response" => {
            // What it answers when it starts.
            let answer = &v["response"]["response"];
            let (models, commands) = (models(&answer["models"]), commands(&answer["commands"]));
            if models.is_none() && commands.is_none() {
                return Vec::new();
            }
            vec![Event::Offers { models, commands }]
        }
        "rate_limit_event" => {
            let windows = &v["rate_limit_info"]["unifiedWindows"];
            let limits = Limits {
                five_hour: window(&windows["five_hour"]),
                seven_day: window(&windows["seven_day"]),
            };
            if limits == Limits::default() {
                Vec::new()
            } else {
                vec![Event::Limits(limits)]
            }
        }
        "result" => {
            let context_window = v["modelUsage"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(_, m)| m["contextWindow"].as_u64())
                .max();
            let mut text = said("result");
            if text.is_empty() {
                text = v["errors"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n");
            }
            vec![Event::Done {
                error: v["is_error"].as_bool().unwrap_or(false),
                text,
                cost: v["total_cost_usd"].as_f64(),
                context_window,
            }]
        }
        _ => Vec::new(),
    }
}

pub fn user_message(text: &str, pictures: &[Picture]) -> Value {
    let mut content = json!(text);
    if !pictures.is_empty() {
        let block = |p: &Picture| {
            json!({"type": "image",
                   "source": {"type": "base64", "media_type": p.media, "data": p.data}})
        };
        let mut blocks: Vec<Value> = pictures.iter().map(block).collect();
        if !text.is_empty() {
            blocks.push(json!({"type": "text", "text": text}));
        }
        content = Value::Array(blocks);
    }
    json!({"type": "user", "message": {"role": "user", "content": content}})
}

/// The pictures among the blocks of a message.
pub fn pictures(content: &Value) -> Vec<Picture> {
    let blocks = content.as_array().into_iter().flatten();
    blocks
        .filter(|b| b["type"] == "image")
        .filter_map(|b| {
            Some(Picture {
                media: b["source"]["media_type"].as_str()?.into(),
                data: b["source"]["data"].as_str()?.into(),
            })
        })
        .collect()
}

pub fn control(id: &str, request: Value) -> Value {
    json!({"type": "control_request", "request_id": id, "request": request})
}

fn answer(id: &str, response: Value) -> Value {
    json!({"type": "control_response",
           "response": {"subtype": "success", "request_id": id, "response": response}})
}

/// The tool runs, with `input`; `rules`: what is not asked again.
pub fn allow(id: &str, input: &Value, rules: Vec<Value>) -> Value {
    let mut response = json!({"behavior": "allow", "updatedInput": input});
    if !rules.is_empty() {
        response["updatedPermissions"] = Value::Array(rules);
    }
    answer(id, response)
}

/// The tool doesn't run; Claude reads why.
pub fn deny(id: &str, why: &str) -> Value {
    answer(id, json!({"behavior": "deny", "message": why}))
}

/// For a control request the plugin has no answer to.
pub fn unsupported(id: &str) -> Value {
    json!({"type": "control_response",
           "response": {"subtype": "error", "request_id": id, "error": "not supported"}})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(line: Value) -> Event {
        let mut events = parse(&line.to_string());
        assert_eq!(events.len(), 1, "{events:?}");
        events.remove(0)
    }

    #[test]
    fn nothing_is_skipped_by_the_arguments_but_when_asked() {
        for mode in Mode::ALL {
            let args = arguments(mode, None, "", true, "");
            assert_eq!(
                args.contains(&"--dangerously-skip-permissions".to_string()),
                mode == Mode::Bypass,
                "{mode:?}"
            );
            assert!(args
                .windows(2)
                .any(|w| w == ["--permission-prompt-tool", "stdio"]));
        }
        let args = arguments(Mode::Plan, Some("abc"), "", false, "");
        assert!(args.windows(2).any(|w| w == ["--permission-mode", "plan"]));
        assert!(args.windows(2).any(|w| w == ["--resume", "abc"]));
        assert!(!args.contains(&THINKING.to_string()));
        assert_eq!(Mode::from_name("manual"), Some(Mode::Ask));
        assert_eq!(Mode::from_name("nope"), None);
    }

    #[test]
    fn a_permission_is_read_and_answered() {
        let ask = one(
            json!({"type": "control_request", "request_id": "r1", "request": {
            "subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "ls"},
            "description": "List", "permission_suggestions": [{"type": "setMode"}]}}),
        );
        let Event::Ask(request) = ask else { panic!() };
        assert_eq!(
            (request.tool.name.as_str(), request.suggestions.len()),
            ("Bash", 1)
        );
        let yes = allow("r1", &request.tool.input, Vec::new());
        assert_eq!(yes["response"]["response"]["behavior"], "allow");
        assert_eq!(yes["response"]["response"]["updatedInput"]["command"], "ls");
        assert!(yes["response"]["response"]
            .get("updatedPermissions")
            .is_none());
        let always = allow("r1", &request.tool.input, request.suggestions.clone());
        assert_eq!(
            always["response"]["response"]["updatedPermissions"][0]["type"],
            "setMode"
        );
        assert_eq!(deny("r1", "no")["response"]["response"]["message"], "no");
        assert_eq!(
            one(
                json!({"type": "control_request", "request_id": "h", "request": {"subtype": "hook_callback"}})
            ),
            Event::Unknown("h".into())
        );
    }

    #[test]
    fn answers_tools_and_limits_are_read() {
        let said = one(
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {
            "content": [{"type": "text", "text": "Hi"},
                        {"type": "tool_use", "id": "t1", "name": "Edit", "input": {}}],
            "usage": {"input_tokens": 2, "cache_read_input_tokens": 100,
                      "cache_creation_input_tokens": 10, "output_tokens": 5}}}),
        );
        let Event::Said {
            thought: None,
            text,
            tools,
            context,
            side,
        } = said
        else {
            panic!()
        };
        assert_eq!(
            (text.as_deref(), tools.len(), context, side),
            (Some("Hi"), 1, Some(117), false)
        );
        let result = one(
            json!({"type": "user", "tool_use_result": {"filePath": "/a"}, "message": {
            "content": [{"type": "tool_result", "tool_use_id": "t1", "content": [{"type": "text", "text": "done"}]}]}}),
        );
        assert!(
            matches!(result, Event::ToolResult { ref text, error: false, .. } if text == "done")
        );
        let limits = one(
            json!({"type": "rate_limit_event", "rate_limit_info": {"unifiedWindows": {
            "five_hour": {"utilization": 0.35, "resetsAt": 10}, "seven_day": {"utilization": 0.5, "resetsAt": 20}}}}),
        );
        let Event::Limits(limits) = limits else {
            panic!()
        };
        assert_eq!(limits.five_hour.unwrap().used_percentage.round(), 35.0);
        assert_eq!(limits.seven_day.unwrap().resets_at, 20);
        let done = one(
            json!({"type": "result", "is_error": true, "errors": ["boom"], "total_cost_usd": 0.5,
            "modelUsage": {"m": {"contextWindow": 200000}}}),
        );
        assert_eq!(
            done,
            Event::Done {
                error: true,
                text: "boom".into(),
                cost: Some(0.5),
                context_window: Some(200000)
            }
        );
        assert!(parse("not json").is_empty());
        // What an agent Claude started writes is not mixed with the answer.
        assert!(parse(
            &json!({"type": "stream_event", "parent_tool_use_id": "x",
            "event": {"delta": {"type": "text_delta", "text": "a"}}})
            .to_string()
        )
        .is_empty());
    }

    #[test]
    fn what_it_offers_and_what_it_thinks_are_read() {
        let answer = one(
            json!({"type": "control_response", "response": {"subtype": "success",
            "request_id": "init", "response": {
                "models": [{"value": "default", "displayName": "Default", "resolvedModel": "claude-x"}],
                "commands": [{"name": "cost", "description": "What it costs", "argumentHint": "[a]"}]}}}),
        );
        let Event::Offers {
            models: Some(models),
            commands: Some(commands),
        } = answer
        else {
            panic!("{answer:?}");
        };
        assert_eq!(
            (models[0].value.as_str(), models[0].id.as_str()),
            ("default", "claude-x")
        );
        assert_eq!(
            (commands[0].name.as_str(), commands[0].hint.as_str()),
            ("cost", "[a]")
        );
        // The answer to another question says nothing of them.
        let other = json!({"type": "control_response", "response": {"subtype": "success",
            "request_id": "m", "response": {"model": "claude-x"}}});
        assert!(parse(&other.to_string()).is_empty());
        let piece = json!({"type": "stream_event", "parent_tool_use_id": null,
            "event": {"delta": {"type": "thinking_delta", "thinking": "Hm"}}});
        assert_eq!(one(piece), Event::Thinking("Hm".into()));
        let whole = |text: &str| {
            one(json!({"type": "assistant", "message": {"content": [
                {"type": "thinking", "thinking": text}]}}))
        };
        assert!(matches!(
            whole("Hm"),
            Event::Said {
                thought: Some(_),
                text: None,
                ..
            }
        ));
        assert!(matches!(whole(""), Event::Said { thought: None, .. }));
    }

    #[test]
    fn a_picture_goes_with_what_is_said_and_is_read_back() {
        let picture = Picture {
            media: "image/png".into(),
            data: "aGk=".into(),
        };
        let sent = user_message("See", std::slice::from_ref(&picture));
        let content = &sent["message"]["content"];
        assert_eq!(content[0]["source"]["media_type"], "image/png");
        assert_eq!(content[1]["text"], "See");
        assert_eq!(pictures(content), [picture]);
        assert_eq!(user_message("See", &[])["message"]["content"], "See");
    }
}
