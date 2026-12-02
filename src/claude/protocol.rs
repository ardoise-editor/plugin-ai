//! What `claude -p --input-format stream-json --output-format stream-json
//! --permission-prompt-tool stdio` says and hears: a JSON object a line.
//! Only what the panel shows or answers is read; the rest is left aside.

use serde_json::{json, Value};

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

/// The arguments of `claude` for a conversation, new or taken up again.
pub fn arguments(mode: Mode, resume: Option<&str>, model: &str, extra: &str) -> Vec<String> {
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
    ]
    .map(String::from)
    .to_vec();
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

#[derive(Debug, Clone, PartialEq)]
pub struct ToolUse {
    pub id: String,
    pub name: String,
    pub input: Value,
}

/// A permission asked: a tool that waits.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub id: String,
    pub tool: String,
    pub input: Value,
    pub description: String,
    /// What would not be asked again, as Claude Code offers it.
    pub suggestions: Vec<Value>,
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
    /// A piece of the text being written.
    Delta(String),
    /// A whole block of an answer: a text, or tools to use. `side`: of an
    /// agent Claude started.
    Said {
        text: Option<String>,
        tools: Vec<ToolUse>,
        /// The size of the conversation, in tokens.
        context: Option<u64>,
        side: bool,
    },
    ToolResult {
        id: String,
        error: bool,
        text: String,
        /// What the tool gives besides its text (the file before its edit).
        data: Value,
    },
    Ask(Request),
    AskCancelled(String),
    Limits(Limits),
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

fn text_of(content: &Value) -> String {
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
            _ => Vec::new(),
        },
        "stream_event" => {
            let delta = &v["event"]["delta"];
            match delta["text"].as_str() {
                Some(text) if !side && delta["type"] == "text_delta" => {
                    vec![Event::Delta(text.to_string())]
                }
                _ => Vec::new(),
            }
        }
        "assistant" => {
            let blocks = v["message"]["content"].as_array();
            let blocks = blocks.map(Vec::as_slice).unwrap_or_default();
            let text: Vec<&str> = blocks
                .iter()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str())
                .collect();
            let tools = blocks
                .iter()
                .filter(|b| b["type"] == "tool_use")
                .map(|b| ToolUse {
                    id: b["id"].as_str().unwrap_or_default().into(),
                    name: b["name"].as_str().unwrap_or_default().into(),
                    input: b["input"].clone(),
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
                text: (!text.is_empty()).then(|| text.join("\n")),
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
            })
            .collect(),
        "control_request" => {
            let r = &v["request"];
            let id = said("request_id");
            if r["subtype"] != "can_use_tool" {
                return vec![Event::Unknown(id)];
            }
            vec![Event::Ask(Request {
                id,
                tool: r["tool_name"].as_str().unwrap_or_default().into(),
                input: r["input"].clone(),
                description: r["description"].as_str().unwrap_or_default().into(),
                suggestions: r["permission_suggestions"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default(),
            })]
        }
        "control_cancel_request" => vec![Event::AskCancelled(said("request_id"))],
        "control_response" if v["response"]["subtype"] == "error" => vec![Event::Refused(
            v["response"]["error"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
        )],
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

pub fn user_message(text: &str) -> Value {
    json!({"type": "user", "message": {"role": "user", "content": text}})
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
            let args = arguments(mode, None, "", "");
            assert_eq!(
                args.contains(&"--dangerously-skip-permissions".to_string()),
                mode == Mode::Bypass,
                "{mode:?}"
            );
            assert!(args
                .windows(2)
                .any(|w| w == ["--permission-prompt-tool", "stdio"]));
        }
        let args = arguments(Mode::Plan, Some("abc"), "", "");
        assert!(args.windows(2).any(|w| w == ["--permission-mode", "plan"]));
        assert!(args.windows(2).any(|w| w == ["--resume", "abc"]));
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
            (request.tool.as_str(), request.suggestions.len()),
            ("Bash", 1)
        );
        let yes = allow("r1", &request.input, Vec::new());
        assert_eq!(yes["response"]["response"]["behavior"], "allow");
        assert_eq!(yes["response"]["response"]["updatedInput"]["command"], "ls");
        assert!(yes["response"]["response"]
            .get("updatedPermissions")
            .is_none());
        let always = allow("r1", &request.input, request.suggestions.clone());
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
}
