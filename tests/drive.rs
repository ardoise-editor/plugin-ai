//! The plugin as the editor sees it: the program, spoken to on its standard
//! streams, with a `claude` of the test (a script) that speaks as Claude Code
//! does. Nothing real is run, and nothing is spent.

#![cfg(unix)]

use std::io::BufReader;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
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
        *shell*)
          say '{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"tool_use","id":"b1","name":"Bash","input":{"command":"{ echo B=2; } >> .env"}}],"usage":{"input_tokens":1,"output_tokens":0}}}'
          sleep 0.4
          echo B=2 >> .env
          say '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"b1","content":""}]}}'
          done_ ;;
        *edit*)
          say '{"type":"stream_event","parent_tool_use_id":null,"event":{"delta":{"type":"text_delta","text":"I will **edit**."}}}'
          say '{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"tool_use","id":"t1","name":"Edit","input":{"file_path":"'"$PWD"'/notes.txt","old_string":"before","new_string":"after"}}],"usage":{"input_tokens":100,"output_tokens":0}}}'
          say '{"type":"control_request","request_id":"req-1","request":{"subtype":"can_use_tool","tool_name":"Edit","input":{"file_path":"'"$PWD"'/notes.txt","old_string":"before","new_string":"after"},"permission_suggestions":[{"type":"setMode","mode":"acceptEdits","destination":"session"}]}}'
          ;;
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
        json!({"type": "user", "cwd": project, "message": {"content": "An old question"}})
            .to_string(),
    )
    .unwrap();
    std::fs::write(
        data.join("accounts.json"),
        json!([{"name": "tester", "dir": account, "program": fake}]).to_string(),
    )
    .unwrap();

    let log = root.join("fake");
    let mut child = Command::new(env!("CARGO_BIN_EXE_ai-plugin"))
        .env("HOME", &home)
        .env("FAKE_LOG", &log)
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
    editor.notify("panel/opened", json!({"panel": "chat"}));
    // The home folder at first, whatever is open.
    editor.shows("\"selected\":\"Home · ~\"");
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
    editor.press("folder", json!(format!("Project · {}", project.display())));
    editor.shows("An old question");

    // A folder not trusted: nothing runs.
    editor.press("send", json!("edit the notes"));
    editor.hears("window/confirm", "Do you trust this folder?");
    std::thread::sleep(Duration::from_millis(300));
    assert!(!log.with_extension("args").exists(), "nothing was started");
    editor.shows("\"value\":\"edit the notes\"");

    // Trusted: the permission waits in the chat, and nothing is changed.
    editor.yes = true;
    editor.press("send", json!("edit the notes"));
    editor.shows("Claude asks to use Edit");
    editor.shows("ask|req-1|allow");
    // Typed, drawn as typed, then emptied: the editor sees a change.
    editor.drafts.clear();
    editor.yes = false;
    let args = read(log.with_extension("args"));
    assert!(args.contains("--permission-prompt-tool stdio"), "{args}");
    assert!(args.contains("--permission-mode default"), "{args}");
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
    editor.shows("🔒 Edit — allowed");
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
    editor.shows("🔒 Edit — denied");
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
    assert!(read(data.join("settings.json")).contains("bypassPermissions"));
    editor.press("mode", json!("Ask before acting"));

    // A past conversation is read back, then taken up where it was.
    let label = {
        let page: Value = serde_json::from_str(&editor.panel).unwrap();
        let options = page["children"][2]["children"][2]["options"].clone();
        options
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .find(|o| o.contains("aaaaaaaa"))
            .unwrap()
            .to_string()
    };
    editor.press("session", json!(label));
    editor.shows("\"text\":\"An old question\"");
    editor.press("send", json!("hello again"));
    editor.shows("Hello from the fake.");
    let args = read(log.with_extension("args"));
    assert!(
        args.lines()
            .last()
            .unwrap()
            .contains("--resume aaaaaaaa-old"),
        "{args}"
    );

    // Another folder: asked first, as a conversation can't move.
    editor.heard.clear();
    editor.press(
        "folder",
        json!(format!("Project · {}", elsewhere.display())),
    );
    editor.hears("window/confirm", "new conversation");
    editor.shows("\"text\":\"An old question\"");
    // Browsed to.
    editor.yes = true;
    editor.picked = json!(home);
    editor.press("folder", json!("Browse…"));
    editor.hears("window/pickFile", "\"folder\":true");
    editor.shows("\"selected\":\"Home · ~\"");
    editor.shows("Write what Claude has to do.");
    editor.press("folder", json!(format!("Project · {}", project.display())));
    editor.yes = false;

    // A new one takes up nothing.
    editor.press("new", Value::Null);
    editor.shows("Write what Claude has to do.");
    editor.press("send", json!("hello new"));
    editor.shows("Hello from the fake.");
    let args = read(log.with_extension("args"));
    assert!(!args.lines().last().unwrap().contains("--resume"), "{args}");
}
