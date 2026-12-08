//! The plugin as the editor sees it: the program, spoken to on its standard
//! streams, with a `claude` of the test (a script) that speaks as Claude Code
//! does. Nothing real is run, and nothing is spent.

#![cfg(unix)]

use std::io::BufReader;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use ardoise_plugin::protocol::{read_message, write_message, Message};
use serde_json::{json, Value};

const WAIT: Duration = Duration::from_secs(20);

/// Says what a turn of Claude Code says. Told "edit", it asks to edit
/// `notes.txt` and does it only when allowed. What it was started with and
/// what it reads are written down.
const FAKE: &str = r#"#!/bin/sh
echo "$@" >> "$FAKE_LOG.args"
echo "$CLAUDE_CONFIG_DIR" >> "$FAKE_LOG.account"
say() { printf '%s\n' "$1"; }
done_() { say '{"type":"result","subtype":"success","is_error":false,"result":"ok","total_cost_usd":0.25,"modelUsage":{"m":{"contextWindow":1000}}}'; }
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$FAKE_LOG.in"
  case "$line" in
    *'"type":"user"'*)
      say '{"type":"system","subtype":"init","session_id":"11111111-2222","model":"claude-opus-5-5","permissionMode":"default"}'
      say '{"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{"five_hour":{"utilization":0.42,"resetsAt":4000000000},"seven_day":{"utilization":0.1,"resetsAt":4000000000}}}}'
      case "$line" in
        *hang*) ;;
        *shell*)
          say '{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"tool_use","id":"b1","name":"Bash","input":{"command":"{ echo B=2; } >> .env"}}],"usage":{"input_tokens":1,"output_tokens":0}}}'
          sleep 0.4
          echo B=2 >> .env
          say '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"b1","content":""}]}}'
          done_ ;;
        *edit*)
          say '{"type":"stream_event","parent_tool_use_id":null,"event":{"delta":{"type":"text_delta","text":"I will **edit**."}}}'
          say '{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"tool_use","id":"t1","name":"Edit","input":{"file_path":"'"$PWD"'/notes.txt","old_string":"before","new_string":"after"}}],"usage":{"input_tokens":100,"output_tokens":0}}}'
          say '{"type":"control_request","request_id":"req-1","request":{"subtype":"can_use_tool","tool_use_id":"t1","tool_name":"Edit","input":{"file_path":"'"$PWD"'/notes.txt","old_string":"before","new_string":"after"},"permission_suggestions":[{"type":"setMode","mode":"acceptEdits","destination":"session"}]}}'
          ;;
        *"am i in"*)
          say '{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"text","text":"Not logged in · Please run /login"}]}}'
          say '{"type":"result","subtype":"success","is_error":true,"result":"Not logged in · Please run /login"}' ;;
        *) say '{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"text","text":"Hello from the fake."}]}}'; done_ ;;
      esac ;;
    *'"behavior":"allow"'*)
      echo after > notes.txt
      say '{"type":"user","tool_use_result":{"filePath":"'"$PWD"'/notes.txt","originalFile":"before\n","structuredPatch":[{"newStart":1,"lines":["-before","+after"]}]},"message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"done"}]}}'
      done_ ;;
    *'"behavior":"deny"'*)
      say '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","is_error":true,"content":"refused"}]}}'
      done_ ;;
  esac
done
"#;

struct Editor {
    child: Child,
    to: ChildStdin,
    from: Receiver<Message>,
    yes: bool,
    panel: String,
    /// What the field was drawn with, each time it changed.
    drafts: Vec<String>,
    status: Option<Value>,
    heard: Vec<(String, Value)>,
    /// What the folder dialog of the editor answers.
    picked: Value,
    /// What `editor/activeFile` is answered.
    active: Value,
}

impl Editor {
    /// The plugin started, and told where it is.
    fn start(home: &Path, data: &Path, log: &Path) -> Editor {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ai-plugin"))
            .env("HOME", home)
            // Not the agents of this machine.
            .env("PATH", "/usr/bin:/bin")
            .env("FAKE_LOG", log)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let to = child.stdin.take().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let (tx, from) = channel();
        std::thread::spawn(move || {
            while let Ok(Some(message)) = read_message(&mut out) {
                if tx.send(message).is_err() {
                    break;
                }
            }
        });
        let mut editor = Editor {
            child,
            to,
            from,
            yes: false,
            panel: String::new(),
            drafts: Vec::new(),
            status: None,
            heard: Vec::new(),
            active: Value::Null,
            picked: Value::Null,
        };
        editor.send(Message::request(
            1,
            "initialize",
            json!({"api": 1, "app_version": "2.11.0", "settings": {"locale": "en", "dark": true},
                   "workspace": [], "plugin_dir": env!("CARGO_MANIFEST_DIR"), "data_dir": data}),
        ));
        editor
    }

    fn send(&mut self, message: Message) {
        write_message(&mut self.to, &message).unwrap();
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(Message::notification(method, params));
    }

    fn press(&mut self, action: &str, value: Value) {
        let mut event = json!({"panel": "chat", "action": action});
        if !value.is_null() {
            event["value"] = value;
        }
        self.notify("ui/event", event);
    }

    fn pump(&mut self) {
        let Ok(message) = self.from.recv_timeout(Duration::from_millis(50)) else {
            return;
        };
        match message {
            Message::Request { id, method, params } => {
                let answer = match method.as_str() {
                    "window/confirm" => json!(self.yes),
                    "editor/activeFile" => self.active.clone(),
                    "window/pickFile" => self.picked.clone(),
                    _ => Value::Null,
                };
                self.heard.push((method, params));
                self.send(Message::Response {
                    id,
                    result: Ok(answer),
                });
            }
            Message::Notification { method, params } => {
                if method == "ui/render" {
                    self.panel = params["root"].to_string();
                    let draft = params["root"]["children"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|c| c["type"] == "editor")
                        .and_then(|c| c["value"].as_str());
                    if let Some(draft) = draft {
                        if self.drafts.last().map(String::as_str) != Some(draft) {
                            self.drafts.push(draft.to_string());
                        }
                    }
                    self.status = params["root"]["children"]
                        .as_array()
                        .and_then(|c| c.last())
                        .cloned();
                } else {
                    self.heard.push((method, params));
                }
            }
            Message::Response { .. } => {}
        }
    }

    fn until(&mut self, what: &str, done: impl Fn(&Editor) -> bool) {
        let start = Instant::now();
        while !done(self) {
            assert!(
                start.elapsed() < WAIT,
                "waited for {what}\npanel: {}\nheard: {:#?}",
                self.panel,
                self.heard
            );
            self.pump();
        }
    }

    fn shows(&mut self, needle: &str) {
        self.until(&format!("the panel to show {needle}"), |e| {
            e.panel.contains(needle)
        });
    }

    fn hears(&mut self, method: &str, needle: &str) -> Value {
        let find = |e: &Editor| {
            e.heard
                .iter()
                .find(|(m, p)| m == method && p.to_string().contains(needle))
                .map(|(_, p)| p.clone())
        };
        self.until(&format!("{method} with {needle}"), |e| find(e).is_some());
        let params = find(self).unwrap();
        self.heard.clear();
        params
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        let _ = write_message(&mut self.to, &Message::request(99, "shutdown", Value::Null));
        std::thread::sleep(Duration::from_millis(200));
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read(path: PathBuf) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

#[test]
fn a_conversation_with_its_permissions_changes_and_choices() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().canonicalize().unwrap();
    let [home, data, project, account] =
        ["home", "data", "project", "account"].map(|n| root.join(n));
    for dir in [&home, &data, &project, &account] {
        std::fs::create_dir(dir).unwrap();
    }
    let fake = root.join("claude");
    std::fs::write(&fake, FAKE).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(project.join("notes.txt"), "before\n").unwrap();
    // The status line of the account: what it reads, said back.
    std::fs::write(
        account.join("settings.json"),
        json!({"statusLine": {"command":
            "python3 -c 'import json,sys; d=json.load(sys.stdin); print(\"ST\", d[\"model\"][\"display_name\"], d.get(\"rate_limits\",{}).get(\"five_hour\",{}).get(\"used_percentage\"))'"}})
        .to_string(),
    )
    .unwrap();
    // A conversation kept from before, in this project.
    let kept = account.join("projects/p");
    std::fs::create_dir_all(&kept).unwrap();
    std::fs::write(
        kept.join("aaaaaaaa-old.jsonl"),
        [
            json!({"type": "user", "cwd": project, "message": {"content": "An old question"}}),
            json!({"type": "assistant", "message": {"model": "claude-sonnet-5-5", "content": []}}),
        ]
        .map(|line| line.to_string())
        .join("\n"),
    )
    .unwrap();
    std::fs::write(
        data.join("accounts.json"),
        json!([{"name": "tester", "dir": account, "program": fake}]).to_string(),
    )
    .unwrap();

    let log = root.join("fake");
    let mut editor = Editor::start(&home, &data, &log);
    editor.notify("panel/opened", json!({"panel": "chat"}));
    // The home folder at first, whatever is open.
    editor.shows("\"icon\":\"check\",\"label\":\"Home · ~\"");
    editor.shows("Ask before acting");
    // A project added later, and a file opened, are offered.
    let elsewhere = root.join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    editor.notify(
        "event/workspaceChanged",
        json!({"folders": [project, elsewhere]}),
    );
    editor.shows(&format!("Project · {}", elsewhere.display()));
    editor.notify("event/fileOpened", json!({"path": home.join("sub/x.rs")}));
    editor.shows("Open files (x.rs) · ~/sub");
    editor.notify("event/fileClosed", json!({"path": home.join("sub/x.rs")}));
    editor.until("it to go", |e| !e.panel.contains("~/sub"));
    editor.press(&format!("folder|{}", project.display()), Value::Null);
    editor.press("sessions", Value::Null);
    editor.shows("An old question");
    editor.press("every", json!("all"));
    editor.shows("\"selected\":\"all\"");
    editor.press("every", json!("here"));
    editor.shows("\"selected\":\"here\"");
    editor.press("sessions", Value::Null);
    editor.until("the list to close", |e| {
        !e.panel.contains("An old question")
    });

    // The model of the settings is for the new conversations.
    editor.notify(
        "ui/event",
        json!({"panel": "settings", "action": "model", "value": "haiku"}),
    );

    // A folder not trusted: nothing runs.
    editor.press("send", json!("edit the notes"));
    editor.hears("window/confirm", "Do you trust this folder?");
    std::thread::sleep(Duration::from_millis(300));
    assert!(!log.with_extension("args").exists(), "nothing was started");
    editor.shows("\"value\":\"edit the notes\"");

    // Trusted: the permission waits in the chat, and nothing is changed.
    editor.yes = true;
    editor.press("send", json!("edit the notes"));
    editor.shows("Claude wants to change a file");
    editor.shows("notes.txt  +1 -1");
    editor.shows("ask|req-1|allow");
    // Typed, drawn as typed, then emptied: the editor sees a change.
    editor.drafts.clear();
    editor.yes = false;
    let args = read(log.with_extension("args"));
    assert!(args.contains("--permission-prompt-tool stdio"), "{args}");
    assert!(args.contains("--permission-mode default"), "{args}");
    assert!(args.contains("--model haiku"), "{args}");
    assert!(!args.contains("dangerously"), "{args}");
    assert_eq!(
        read(log.with_extension("account")).trim(),
        account.display().to_string()
    );
    assert_eq!(read(project.join("notes.txt")), "before\n");
    // Seen before it is allowed.
    editor.press("ask|req-1|diff", Value::Null);
    let diff = editor.hears("editor/openDiff", "proposed");
    assert!(diff.to_string().contains("after"), "{diff}");
    // An answer to another request changes nothing.
    editor.press("ask|other|allow", Value::Null);
    std::thread::sleep(Duration::from_millis(300));
    assert!(!read(log.with_extension("in")).contains("behavior"));

    // Allowed: the file changes, is marked from what it held, and opened.
    editor.press("ask|req-1|allow", Value::Null);
    let base = editor.hears("editor/setBase", "notes.txt");
    assert_eq!(base["text"], "before\n");
    let opened = {
        editor.until("the file to open", |e| {
            e.heard.iter().any(|(m, _)| m == "editor/openFile")
        });
        editor
            .heard
            .iter()
            .find(|(m, _)| m == "editor/openFile")
            .unwrap()
            .1
            .clone()
    };
    assert_eq!(opened["line"], 1);
    assert_eq!(read(project.join("notes.txt")), "after\n");
    editor.shows("Changed files (1)");
    editor.shows("\"text\":\"allowed\"");
    // The status line got the model and the limits heard.
    editor.until("the status line", |e| {
        let screen = e.status.as_ref().map(Value::to_string).unwrap_or_default();
        screen.contains("ST Opus 5.5 42")
    });

    // Refused, with why: Claude hears it, the file stays.
    std::fs::write(project.join("notes.txt"), "before\n").unwrap();
    editor.press("prompt", json!("edit again"));
    editor.press("send", json!("edit again"));
    editor.shows("ask|req-1|allow");
    let last: Vec<&str> = editor
        .drafts
        .iter()
        .rev()
        .take(2)
        .rev()
        .map(String::as_str)
        .collect();
    assert_eq!(last, ["edit again", ""], "{:?}", editor.drafts);
    editor.press("ask|req-1|why", json!("not now"));
    editor.press("ask|req-1|deny", Value::Null);
    editor.shows("\"text\":\"denied\"");
    editor.until("the end of the turn", |e| {
        e.panel.contains("\"action\":\"send\"")
    });
    assert!(read(log.with_extension("in")).contains("The user refused: not now"));
    assert_eq!(read(project.join("notes.txt")), "before\n");

    // Always: the rule goes back with the answer, and the mode follows.
    editor.press("send", json!("edit once more"));
    editor.shows("ask|req-1|always|0");
    editor.press("ask|req-1|always|0", Value::Null);
    editor.until("the rule", |_| {
        read(log.with_extension("in")).contains("updatedPermissions")
    });
    editor.shows("\"selected\":\"Accept edits\"");

    // Following off: changed, marked, not opened.
    editor.press("follow", json!(false));
    editor.until("the end of the turn", |e| {
        e.panel.contains("\"action\":\"send\"")
    });
    editor.heard.clear();
    std::fs::write(project.join("notes.txt"), "before\n").unwrap();
    editor.press("send", json!("edit quietly"));
    editor.shows("ask|req-1|allow");
    editor.press("ask|req-1|allow", Value::Null);
    editor.hears("editor/setBase", "notes.txt");
    for _ in 0..10 {
        editor.pump();
    }
    assert!(!editor.heard.iter().any(|(m, _)| m == "editor/openFile"));

    // A command that writes a file git ignores: seen, compared, opened.
    editor.press("follow", json!(true));
    std::fs::write(project.join(".gitignore"), ".env\n").unwrap();
    std::fs::write(project.join(".env"), "A=1\n").unwrap();
    std::thread::sleep(Duration::from_millis(100));
    editor.heard.clear();
    editor.press("send", json!("use the shell"));
    editor.until("the .env to open", |e| {
        e.heard
            .iter()
            .any(|(m, p)| m == "editor/openFile" && p.to_string().contains(".env"))
    });
    let said = |method: &str| {
        editor
            .heard
            .iter()
            .find(|(m, p)| m == method && p.to_string().contains(".env"))
            .map(|(_, p)| p.clone())
            .unwrap()
    };
    assert_eq!(said("editor/openFile")["line"], 2);
    assert_eq!(said("editor/setBase")["text"], "A=1\n");
    editor.until("the end of the turn", |e| {
        e.panel.contains("\"action\":\"send\"")
    });

    // The files and lines sent from the menus land in the field.
    editor.notify(
        "command",
        json!({"command": "ai.send_file", "context": {"file": project.join("notes.txt")}}),
    );
    editor.shows("\"value\":\"@notes.txt \"");
    editor.active = json!({"path": project.join("notes.txt"), "text": "", "lines": [2, 5]});
    editor.notify("command", json!({"command": "ai.send_lines"}));
    editor.shows("@notes.txt @notes.txt#L2-5 ");

    // The mode that skips all is confirmed first; refused, nothing changes.
    let bypass = "⚠ Bypass permissions";
    editor.press("mode", json!(bypass));
    editor.hears("window/confirm", "dangerously-skip-permissions");
    // (The fake says "default" at each turn: the list went back to it.)
    editor.shows("\"selected\":\"Ask before acting\"");
    editor.yes = true;
    editor.press("mode", json!(bypass));
    editor.shows("without asking");
    editor.yes = false;
    // It takes another `claude`, which takes the conversation up again.
    editor.press("send", json!("hello"));
    editor.shows("Hello from the fake.");
    let args = read(log.with_extension("args"));
    let last = args.lines().last().unwrap();
    assert!(last.contains("--dangerously-skip-permissions"), "{last}");
    assert!(last.contains("--resume 11111111-2222"), "{last}");
    assert!(last.contains("--model claude-opus-5-5"), "its own: {last}");
    // Not kept: the next start asks again before it skips anything.
    assert!(!read(data.join("settings.json")).contains("bypassPermissions"));
    editor.press("mode", json!("Ask before acting"));

    // A past conversation is read back, then taken up where it was.
    editor.press("sessions", Value::Null);
    editor.shows("\"id\":\"aaaaaaaa-old\"");
    editor.press("session", json!("aaaaaaaa-old"));
    editor.shows("\"text\":\"An old question\"");
    editor.press("send", json!("hello again"));
    editor.shows("Hello from the fake.");
    let args = read(log.with_extension("args"));
    assert!(
        args.lines()
            .last()
            .unwrap()
            .contains("--resume aaaaaaaa-old --model claude-sonnet-5-5"),
        "{args}"
    );

    // Another folder: asked first, as a conversation can't move.
    editor.heard.clear();
    editor.press(&format!("folder|{}", elsewhere.display()), Value::Null);
    editor.hears("window/confirm", "new conversation");
    editor.shows("\"text\":\"An old question\"");
    // Browsed to.
    editor.yes = true;
    editor.picked = json!(home);
    editor.press("browse", Value::Null);
    editor.hears("window/pickFile", "\"folder\":true");
    editor.shows("\"icon\":\"check\",\"label\":\"Home · ~\"");
    editor.shows("What should Claude do?");
    editor.press(&format!("folder|{}", project.display()), Value::Null);
    editor.yes = false;

    // A new one takes up nothing.
    editor.press("new", Value::Null);
    editor.shows("What should Claude do?");
    editor.press("prompt", json!("1\n2\n3\n4"));
    editor.shows("\"height\":83.0,\"id\":\"prompt\"");
    editor.press("prompt", json!("being typed"));
    editor.shows("\"height\":66.75,\"id\":\"prompt\"");
    editor.press("suggest|0", Value::Null);
    editor.shows("\"text\":\"Explain this project\"");
    editor.shows("Hello from the fake.");
    editor.shows("\"value\":\"being typed\"");
    editor.until("the end of the turn", |e| {
        e.panel.contains("\"action\":\"send\"")
    });
    editor.press("new", Value::Null);
    editor.shows("It works in /…/project · It will ask before acting.");
    editor.press("send", json!("hello new"));
    editor.shows("Hello from the fake.");
    let args = read(log.with_extension("args"));
    assert!(!args.lines().last().unwrap().contains("--resume"), "{args}");
    assert!(args.trim_end().ends_with("--model haiku"), "{args}");
    editor.until("the end of the turn", |e| {
        e.panel.contains("\"action\":\"send\"")
    });

    // Not logged in: said once, with the command of this very account and
    // the others to choose from.
    editor.press("send", json!("am i in"));
    editor.shows("Claude is not logged in");
    assert!(!editor.panel.contains("Please run"), "{}", editor.panel);
    editor.press("login.copy", Value::Null);
    let account = format!("CLAUDE_CONFIG_DIR={}", account.display());
    let copied = editor.hears("window/copy", "/login").to_string();
    assert!(copied.contains(&account), "{copied}");
    let bin = home.join(".opencode/bin");
    std::fs::create_dir_all(&bin).unwrap();
    write_program(&bin.join("opencode"), "#!/bin/sh\nexit 1\n");
    editor.press("reload", Value::Null);
    editor.shows("account|OpenCode");
    editor.press("account|OpenCode", Value::Null);
    editor.shows("\"selected\":\"OpenCode\"");
}

/// An agent that speaks the Agent Client Protocol: it has to be logged in,
/// offers two models, and edits `notes.txt` only when allowed.
const AGENT: &str = r#"#!/usr/bin/env python3
import json, os, sys, time
log = open(os.environ["FAKE_LOG"] + ".acp", "a")
logged = False
model, mode, cwd, prompt = "m1", "ask", "", None
def out(**m):
    print(json.dumps(dict(jsonrpc="2.0", **m)), flush=True)
def update(session, **u):
    out(method="session/update", params=dict(sessionId=session, update=u))
def settings():
    pick = lambda i, now, *v: dict(id=i, name=i.title(), category=i, type="select", currentValue=now,
        options=[dict(value=x, name=x.upper()) for x in v])
    return [pick("mode", mode, "ask", "yolo"), pick("model", model, "m1", "m2")]
def say(session, text, kind="agent_message_chunk"):
    update(session, sessionUpdate=kind, content=dict(type="text", text=text))
def end(why="end_turn"):
    global prompt
    out(id=prompt, result=dict(stopReason=why)); prompt = None
for line in sys.stdin:
    log.write(line); log.flush()
    m = json.loads(line); p = m.get("params") or {}; i = m.get("id"); what = m.get("method")
    s = p.get("sessionId")
    if what == "initialize":
        print("starting: not a message", flush=True)
        out(id=i, result=dict(protocolVersion=1, agentCapabilities=dict(loadSession=True,
            sessionCapabilities=dict(list={}, close={}, delete={})), authMethods=[dict(id="key", name="Use a key")]))
    elif what == "authenticate":
        logged = True; out(id=i, result={})
    elif what == "session/list":
        out(id=i, result=dict(sessions=[dict(sessionId="old-one", cwd=cwd or p.get("cwd", "/"),
            title="An old talk", updatedAt="2026-01-02T03:04:05Z")], nextCursor="again"))
    elif what in ("session/new", "session/load") and not logged:
        out(id=i, error=dict(code=-32000, message="Authentication required"))
    elif what == "session/new":
        cwd, model, mode = p["cwd"], "m1", "ask"
        out(id=i, result=dict(sessionId="new-" + str(os.getpid()), configOptions=settings()))
    elif what == "session/load":
        cwd = p["cwd"]
        say(s, "What was ", "user_message_chunk"); say(s, "asked", "user_message_chunk")
        update(s, sessionUpdate="tool_call", toolCallId="past", kind="edit", title="edit", status="completed",
            content=[dict(type="diff", path=cwd + "/notes.txt", oldText="a", newText="b")])
        say(s, "What was answered"); out(id=i, result=dict(configOptions=settings()))
    elif what == "session/set_config_option":
        if p["configId"] == "model": model = p["value"]
        else: mode = p["value"]
        out(id=i, result=dict(configOptions=settings()))
    elif what == "session/prompt":
        prompt, text = i, p["prompt"][0]["text"]
        if "edit" in text:
            say(s, "I will "); say(s, "**edit**.")
            tool = str(time.time())
            update(s, sessionUpdate="tool_call", toolCallId=tool, name="edit", title="edit", kind="edit", status="pending")
            out(id="ask-1", method="session/request_permission", params=dict(sessionId=s,
                toolCall=dict(toolCallId=tool, rawInput=dict(path="notes.txt"),
                    content=[dict(type="diff", path=cwd + "/notes.txt", oldText="before", newText="after")]),
                options=[dict(optionId="yes", name="Allow once", kind="allow_once"),
                    dict(optionId="ever", name="Always allow edits here", kind="allow_always"),
                    dict(optionId="no", name="Reject", kind="reject_once")]))
        elif "shell" in text:
            update(s, sessionUpdate="tool_call", toolCallId="sh", kind="execute", title="echo",
                status="in_progress", rawInput=dict(command="echo B=2 >> .env"))
            time.sleep(0.4); open(cwd + "/.env", "a").write("B=2\n")
            update(s, sessionUpdate="tool_call_update", toolCallId="sh", status="completed"); end()
        elif "wait" in text: say(s, "Waiting.")
        elif "crash" in text: sys.stderr.write("out of luck\n"); sys.exit(3)
        else:
            out(id="fs", method="fs/read_text_file", params=dict(sessionId=s, path="/x"))
            update(s, sessionUpdate="usage_update", used=50, size=200, cost=dict(amount=0.5, currency="USD"))
            say(s, "Hello with " + model + "."); end()
    elif what == "session/cancel":
        if prompt is not None: end("cancelled")
    elif what is None and i == "ask-1":
        choice = m["result"]["outcome"].get("optionId")
        if choice in ("yes", "ever"):
            text = open(cwd + "/notes.txt").read().replace("before", "after")
            open(cwd + "/notes.txt", "w").write(text)
        update(s or "new-" + str(os.getpid()), sessionUpdate="tool_call_update", toolCallId=tool,
            status="completed" if choice in ("yes", "ever") else "failed")
        if prompt is not None: end()
    elif i is not None and what: out(id=i, result={})
"#;

/// A `claude` where `npm` puts it with nvm, which is not in the `PATH`.
fn home_with_nvm() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join(".nvm/versions/node/v22.1.0/bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(home.path().join(".claude/projects")).unwrap();
    std::fs::create_dir_all(home.path().join("work")).unwrap();
    write_program(&bin.join("claude"), FAKE);
    home
}

fn write_program(path: &Path, script: &str) {
    std::fs::write(path, script).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn what_goes_wrong_can_be_got_out_of() {
    let home = home_with_nvm();
    let work = home.path().join("work");
    std::fs::write(work.join("notes.txt"), "before\n").unwrap();
    let data = tempfile::tempdir().unwrap();
    let log = home.path().join("log");
    let mut editor = Editor::start(home.path(), data.path(), &log);
    editor.yes = true;
    editor.notify("event/workspaceChanged", json!({"folders": [work]}));
    editor.notify("panel/opened", json!({"panel": "chat"}));
    editor.press(&format!("folder|{}", work.display()), Value::Null);
    editor.press("send", json!("hello"));
    editor.shows("Hello from the fake.");

    // It says nothing more: asked twice to stop, it is ended, and the next
    // message takes the conversation up again.
    editor.press("send", json!("hang now"));
    editor.shows("\"stop\"");
    editor.press("stop", Value::Null);
    editor.shows("Force it to stop");
    editor.press("stop", Value::Null);
    editor.until("it is over", |e| !e.panel.contains("\"stop\""));
    editor.press("send", json!("hello again"));
    editor.until("it goes on", |e| {
        e.panel.matches("Hello from the fake.").count() == 2
    });
    assert!(read(home.path().join("log.args")).contains("--resume 11111111-2222"));

    // Allowed for this conversation: the next one asks again.
    editor.press("send", json!("edit it"));
    editor.shows("ask|req-1|always|0");
    editor.press("ask|req-1|always|0", Value::Null);
    editor.shows("\"selected\":\"Accept edits\"");
    editor.until("it is over", |e| !e.panel.contains("\"stop\""));
    editor.press("new", Value::Null);
    editor.shows("\"selected\":\"Ask before acting\"");

    // The folder went: that is what is said.
    std::fs::remove_dir_all(&work).unwrap();
    editor.press("send", json!("hello"));
    editor.shows("is no longer there");
    editor.shows("\"value\":\"hello\"");
}

#[test]
fn a_conversation_with_another_agent() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().canonicalize().unwrap();
    let [home, data, project] = ["home", "data", "project"].map(|n| root.join(n));
    for dir in [&home, &data, &project] {
        std::fs::create_dir(dir).unwrap();
    }
    let agent = root.join("agent");
    std::fs::write(&agent, AGENT).unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(project.join("notes.txt"), "first\nbefore\n").unwrap();
    std::fs::write(
        data.join("agents.json"),
        json!([{"name": "Tester", "command": [agent]}]).to_string(),
    )
    .unwrap();
    let log = root.join("fake");
    let sent = |needle: &str| read(log.with_extension("acp")).matches(needle).count();
    let idle = |e: &Editor| e.panel.contains("\"action\":\"send\"");

    let mut editor = Editor::start(&home, &data, &log);
    editor.notify("event/workspaceChanged", json!({"folders": [project]}));
    editor.notify("panel/opened", json!({"panel": "chat"}));
    editor.shows("\"Tester\"");
    assert_eq!(sent("initialize"), 0, "not started before it is picked");
    editor.press(&format!("folder|{}", project.display()), Value::Null);
    editor.press("account", json!("Tester"));
    editor.shows("What should Tester do?");
    editor.shows("Tester decides by itself");
    editor.press("sessions", Value::Null);
    editor.shows("An old talk");
    editor.press("sessions", Value::Null);

    // A folder not trusted: no conversation is opened in it.
    editor.press("send", json!("hello"));
    editor.hears("window/confirm", "Tester may apply its settings");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(sent("session/new"), 0);

    // Not logged in: said, with the way to; what was typed stays.
    editor.yes = true;
    editor.press("send", json!("hello"));
    editor.shows("Tester is not logged in");
    editor.shows("Authentication required");
    editor.shows("\"value\":\"hello\"");
    // Asked for its models, it is said to start, until it refuses.
    let starting = |e: &Editor| e.panel.contains("Tester is starting");
    editor.press("connect", Value::Null);
    editor.until("the wait to be said", starting);
    assert!(!editor.panel.contains("\"action\":\"connect\""));
    editor.until("the button to be back", |e| {
        !starting(e) && e.panel.contains("\"action\":\"connect\"")
    });
    editor.press("login|key", Value::Null);
    editor.hears("window/notify", "Logged in");

    // Its models are known before anything is said; one is picked.
    editor.press("connect", Value::Null);
    editor.until("the wait to be said", starting);
    editor.shows("setting|model");
    editor.until("the end of the wait", |e| !starting(e));
    editor.shows("What should Tester do?");
    editor.press("setting|model", json!("M2"));
    editor.until("the model to be set", |_| sent("\"value\":\"m2\"") == 1);
    editor.press("send", json!("hello"));
    editor.shows("Hello with m2.");
    editor.shows("25 % · $0.50");
    editor.until("the end of the turn", idle);
    assert_eq!(sent("not supported: fs/read_text_file"), 1);
    assert_eq!(sent("session/new"), 3, "the one opened is the one used");

    // An edit waits in the chat, is seen, then allowed.
    editor.press("send", json!("edit the notes"));
    editor.shows("Tester wants to change a file");
    editor.shows("Always allow edits here");
    let styled = editor.panel.matches("\"style\":\"accent\"").count();
    assert_eq!(styled, 1, "it is seen as a button: {}", editor.panel);
    editor.shows("I will **edit**.");
    let asked = |e: &Editor, choice: usize| {
        let at = e.panel.find("ask|p").unwrap();
        let id = e.panel[at..].split('|').nth(1).unwrap().to_string();
        format!("ask|{id}|choose|{choice}")
    };
    let diff = asked(&editor, 0).replace("choose|0", "diff");
    editor.press(&diff, Value::Null);
    let shown = editor.hears("editor/openDiff", "proposed");
    assert!(shown.to_string().contains("first\\nafter"), "{shown}");
    assert_eq!(read(project.join("notes.txt")), "first\nbefore\n");
    let allow = asked(&editor, 0);
    editor.press(&allow, Value::Null);
    let base = editor.hears("editor/setBase", "notes.txt");
    assert_eq!(
        base["text"], "first\nbefore\n",
        "a piece was said: the whole is found"
    );
    editor.shows("\"text\":\"allowed\"");
    editor.shows("Changed files (1)");
    editor.until("the end of the turn", idle);

    // Refused: nothing is written.
    std::fs::write(project.join("notes.txt"), "before\n").unwrap();
    editor.press("send", json!("edit again"));
    editor.until("the question", |e| e.panel.contains("|choose|2"));
    let deny = asked(&editor, 2);
    editor.press(&deny, Value::Null);
    editor.shows("\"text\":\"denied\"");
    editor.until("the end of the turn", idle);
    assert_eq!(read(project.join("notes.txt")), "before\n");

    // A command: what it wrote is found, and compared.
    std::fs::write(project.join(".env"), "A=1\n").unwrap();
    std::thread::sleep(Duration::from_millis(100));
    editor.heard.clear();
    editor.press("send", json!("use the shell"));
    let base = editor.hears("editor/setBase", ".env");
    assert_eq!(base["text"], "A=1\n");
    editor.until("the end of the turn", idle);

    // Stopped while a permission waits: it is told, and nothing is written.
    editor.press("send", json!("edit and stop"));
    editor.until("the question", |e| e.panel.contains("|choose|2"));
    editor.press("stop", Value::Null);
    editor.until("the end of the turn", idle);
    editor.until("the cancellation", |_| sent("\"cancelled\"") == 1);
    assert_eq!(sent("session/cancel"), 1);
    assert_eq!(read(project.join("notes.txt")), "before\n");

    // It crashes: why is said, and the next message takes it up again
    // without showing the past twice.
    editor.press("send", json!("crash"));
    editor.shows("out of luck");
    editor.until("the end of the turn", idle);
    editor.press("send", json!("hello"));
    editor.until("it to be opened again", |_| sent("session/load") == 2);
    editor.until("its answer", |e| e.panel.matches("Hello with").count() == 2);
    assert!(!editor.panel.contains("What was answered"));
    assert_eq!(sent("authenticate"), 2, "logged in again by itself");
    editor.until("the end of the turn", idle);

    // A mode is for a conversation only, the model for the next ones too.
    editor.press("setting|mode", json!("YOLO"));
    editor.until("the mode", |_| sent("\"value\":\"yolo\"") == 1);
    editor.press("new", Value::Null);
    editor.shows("What should Tester do?");
    editor.shows("\"selected\":\"ASK\"");
    let kept = read(data.join("settings.json"));
    assert!(kept.contains("\"model\": \"m2\""), "{kept}");
    assert!(!kept.contains("yolo"), "{kept}");
    editor.press("send", json!("hello"));
    editor.shows("Hello with m2.");
    editor.until("the end of the turn", idle);
    assert_eq!(sent("\"value\":\"yolo\""), 1);

    // A past conversation is said back; nothing follows from it.
    editor.heard.clear();
    editor.press("sessions", Value::Null);
    editor.shows("An old talk");
    editor.press("session", json!("old-one"));
    editor.shows("What was answered");
    editor.shows("\"text\":\"What was asked\"");
    for _ in 0..10 {
        editor.pump();
    }
    assert!(!editor.heard.iter().any(|(m, _)| m.starts_with("editor/")));
    assert!(!editor.panel.contains("Changed files"));

    // Back to Claude: its modes are there, the agent is ended.
    editor.press("account", json!("Claude"));
    editor.shows("Ask before acting");
    editor.shows("What should Claude do?");
}

#[test]
fn the_settings_of_an_agent_reach_the_chat() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().canonicalize().unwrap();
    let [home, data] = ["home", "data"].map(|n| root.join(n));
    for dir in [&home, &data] {
        std::fs::create_dir(dir).unwrap();
    }
    let agent = root.join("my-codex");
    std::fs::write(&agent, AGENT).unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let log = root.join("fake");
    let on_page = |e: &mut Editor, action: &str, value: Value| {
        e.notify(
            "ui/event",
            json!({"panel": "settings", "action": action, "value": value}),
        );
    };
    let page = |e: &mut Editor, what: &str| {
        e.notify("panel/opened", json!({"panel": "settings"}));
        on_page(e, "ai", json!("Codex"));
        e.until(what, |e| e.panel.contains("program|Codex"));
    };
    let chat = |e: &mut Editor| {
        e.notify("panel/opened", json!({"panel": "chat"}));
        e.until("the chat", |e| e.panel.contains("\"id\":\"account\""));
    };

    let mut editor = Editor::start(&home, &data, &log);
    editor.notify("settings/mode", json!({"draft": true}));
    page(&mut editor, "the page of Codex");

    // The command that installs it is copied, not run.
    on_page(&mut editor, "copy|Codex", Value::Null);
    editor.until("the command", |e| {
        e.heard
            .iter()
            .any(|(_, p)| p["text"] == "npm install -g @agentclientprotocol/codex-acp")
    });

    // Its program is picked: it waits for Apply, then the chat offers it.
    editor.picked = json!(agent);
    on_page(&mut editor, "browse|Codex", Value::Null);
    editor.hears("settings/pending", "\"count\":1");
    assert!(!data.join("settings.json").exists());
    editor.notify("settings/apply", json!({"panel": "settings"}));
    editor.hears("settings/pending", "\"count\":0");
    assert!(read(data.join("settings.json")).contains("my-codex"));
    chat(&mut editor);
    assert!(editor.panel.contains("\"Codex\""), "{}", editor.panel);

    // Started again, the plugin finds it there, and starts it.
    drop(editor);
    let mut editor = Editor::start(&home, &data, &log);
    editor.notify("settings/mode", json!({"draft": true}));
    chat(&mut editor);
    editor.press("account", json!("Codex"));
    editor.shows("What should Codex do?");
    editor.until("it to be started", |_| {
        log.with_extension("acp").exists() && read(log.with_extension("acp")).contains("initialize")
    });
    editor.press("account", json!("Claude"));
    editor.shows("What should Claude do?");

    // Turned off: no longer offered.
    page(&mut editor, "the page of Codex again");
    on_page(&mut editor, "on|Codex", json!(false));
    editor.hears("settings/pending", "\"count\":1");
    editor.notify("settings/apply", json!({"panel": "settings"}));
    editor.hears("settings/pending", "\"count\":0");
    chat(&mut editor);
    assert!(!editor.panel.contains("\"Codex\""), "{}", editor.panel);
}
