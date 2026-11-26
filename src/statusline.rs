//! The status line of the user, as Claude Code runs it: its command reads a
//! JSON object on its standard input and prints lines with ANSI colors.
//! Claude Code doesn't run it when it is driven: the plugin does, with what
//! the conversation said.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::chat::Chat;
use crate::claude::accounts::Account;
use crate::claude::protocol::{Limits, Window};

const WAIT: Duration = Duration::from_secs(5);
/// The height of a line of a screen of the editor, and what is around.
const LINE: u16 = 18;
const AROUND: u16 = 12;
/// The most lines drawn.
const ROWS: u16 = 12;

/// `claude-opus-5-5` → `Opus 5.5`.
pub fn model_name(id: &str) -> String {
    let Some(rest) = id.strip_prefix("claude-") else {
        return id.to_string();
    };
    let mut parts = rest.split('-');
    let Some(family) = parts.next() else {
        return id.to_string();
    };
    let mut name: String = family
        .chars()
        .enumerate()
        .map(|(i, c)| if i == 0 { c.to_ascii_uppercase() } else { c })
        .collect();
    // The version, without the date some ids end with.
    let version: Vec<&str> = parts
        .take_while(|p| p.len() <= 2 && p.chars().all(|c| c.is_ascii_digit()))
        .collect();
    if !version.is_empty() {
        name = format!("{name} {}", version.join("."));
    }
    name
}

/// What the command reads.
pub fn input(chat: &Chat, limits: &Limits, folder: &Path) -> Value {
    let folder = folder.to_string_lossy();
    let used = if chat.context_window > 0 {
        chat.context as f64 * 100.0 / chat.context_window as f64
    } else {
        0.0
    };
    let mut value = json!({
        "session_id": chat.session,
        "cwd": folder,
        "model": {"id": chat.model, "display_name": if chat.model.is_empty() {
            "Claude".to_string()
        } else {
            model_name(&chat.model)
        }},
        "workspace": {"current_dir": folder, "project_dir": folder},
        "cost": {"total_cost_usd": chat.total_cost()},
        "context_window": {
            "used_percentage": used.round(),
            "context_window_size": chat.context_window,
        },
    });
    let mut windows = serde_json::Map::new();
    for (name, window) in [
        ("five_hour", limits.five_hour),
        ("seven_day", limits.seven_day),
    ] {
        if let Some(window) = window {
            windows.insert(name.into(), json!(window));
        }
    }
    if !windows.is_empty() {
        value["rate_limits"] = Value::Object(windows);
    }
    value
}

/// The limits `widget-usage.json` kept (the status line of some writes it),
/// for what is not known yet; a window that started again is left out.
pub fn kept_limits(json: &str, now: i64) -> Limits {
    let value: Value = serde_json::from_str(json).unwrap_or_default();
    let window = |name: &str| {
        let w: Window = serde_json::from_value(value[name].clone()).ok()?;
        (w.resets_at > now).then_some(w)
    };
    Limits {
        five_hour: window("five_hour"),
        seven_day: window("seven_day"),
    }
}

/// Runs the command; what it prints.
pub fn run(
    account: &Account,
    command: &str,
    folder: &Path,
    input: &Value,
) -> Result<String, String> {
    let mut process = Command::new("sh");
    process
        .args(["-c", command])
        .current_dir(folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    account.apply(&mut process);
    // A script reads `CLAUDE_CONFIG_DIR` to say which account it is.
    process.env("CLAUDE_CONFIG_DIR", &account.dir);
    let mut child = process.spawn().map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input.to_string().as_bytes());
    }
    let reader = child.stdout.take().map(|mut out| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = Read::by_ref(&mut out)
                .take(16 * 1024)
                .read_to_end(&mut bytes);
            String::from_utf8_lossy(&bytes).into_owned()
        })
    });
    let start = Instant::now();
    while child.try_wait().map_err(|e| e.to_string())?.is_none() {
        if start.elapsed() > WAIT {
            let _ = child.kill();
            let _ = child.wait();
            return Err("timeout".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(reader.and_then(|r| r.join().ok()).unwrap_or_default())
}

/// What it printed as a terminal `cols` wide shows it, and the height that
/// takes.
pub fn screen(printed: &str, cols: u16) -> (vt100::Parser, u16) {
    let at_least =
        |n: u16| std::num::NonZeroU16::new(n.max(1)).unwrap_or(std::num::NonZeroU16::MIN);
    let mut parser = vt100::Parser::new(at_least(ROWS), at_least(cols.max(20)), 0);
    let text = printed.trim_end().replace('\n', "\r\n");
    parser.process(text.as_bytes());
    let used = parser.screen().cursor_position().0 + 1;
    parser.set_size(at_least(used), at_least(cols.max(20)));
    (parser, used * LINE + AROUND)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_reads_what_claude_code_would_give_it() {
        let chat = Chat {
            model: "claude-opus-5-5".into(),
            context: 50_000,
            context_window: 200_000,
            cost: 0.5,
            cost_before: 1.0,
            ..Chat::default()
        };
        let limits = Limits {
            five_hour: Some(Window {
                used_percentage: 35.0,
                resets_at: 10,
            }),
            seven_day: None,
        };
        let v = input(&chat, &limits, Path::new("/p"));
        assert_eq!(v["model"]["display_name"], "Opus 5.5");
        assert_eq!(v["context_window"]["used_percentage"], 25.0);
        assert_eq!(v["cost"]["total_cost_usd"], 1.5);
        assert_eq!(v["rate_limits"]["five_hour"]["used_percentage"], 35.0);
        assert!(v["rate_limits"].get("seven_day").is_none());
        assert!(input(&Chat::default(), &Limits::default(), Path::new("/p"))
            .get("rate_limits")
            .is_none());
        assert_eq!(model_name("claude-haiku-4-5-20251001"), "Haiku 4.5");
        assert_eq!(model_name("other"), "other");
    }

    #[test]
    fn old_limits_are_taken_while_their_window_lasts() {
        let json = r#"{"five_hour":{"used_percentage":40,"resets_at":100},
                       "seven_day":{"used_percentage":50,"resets_at":900}}"#;
        let limits = kept_limits(json, 500);
        assert_eq!(limits.five_hour, None);
        assert_eq!(limits.seven_day.unwrap().used_percentage, 50.0);
        assert_eq!(kept_limits("no", 0), Limits::default());
    }

    #[test]
    fn the_script_runs_for_the_account_and_its_colors_show() {
        let dir = tempfile::tempdir().unwrap();
        let account = Account {
            name: "perso".into(),
            dir: dir.path().to_path_buf(),
            standard: false,
            program: None,
        };
        let command =
            r#"read -r line; printf '\033[32mok\033[0m %s\n%s' "$CLAUDE_CONFIG_DIR" "$line""#;
        let out = run(&account, command, dir.path(), &json!({"a": 1})).unwrap();
        assert!(out.contains(&dir.path().display().to_string()), "{out}");
        assert!(out.contains(r#"{"a":1}"#));
        let (parser, height) = screen("one\n\x1b[31mtwo\x1b[0m\n", 40);
        assert_eq!(parser.screen().size().0.get(), 2);
        assert_eq!(height, 2 * LINE + AROUND);
        // A long line goes on the next ones.
        assert_eq!(screen(&"a".repeat(90), 40).0.screen().size().0.get(), 3);
    }
}
