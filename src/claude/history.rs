//! The conversations Claude Code kept: a `.jsonl` file each, under
//! `projects/` in the folder of the account. Their form is not documented:
//! what can't be read is left out.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

use super::protocol::{self, tool};
use crate::agent::{Session, ToolUse};
use crate::chat::is_list;
use crate::pictures::Picture;

/// The conversations looked at, the latest ones.
const MOST: usize = 300;
/// How much of a file is read to find where it was held and how it began,
/// and from its end for its title.
const HEAD: u64 = 1024 * 1024;
const TAIL: u64 = 256 * 1024;

/// Whether a line is of the user: not of an agent, nor added by the program.
fn is_user(line: &Value) -> bool {
    line["type"] == "user"
        && line["isMeta"].as_bool() != Some(true)
        && line["isSidechain"].as_bool() != Some(true)
}

/// What the user typed in a line, if it is that: not what a tool answered,
/// nor what the program added.
fn prompt(line: &Value) -> Option<String> {
    if !is_user(line) {
        return None;
    }
    let content = &line["message"]["content"];
    let text = match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    let text = text.trim();
    let added = text.is_empty()
        || text.starts_with('<')
        || text.starts_with("Caveat:")
        || text.starts_with("[Request interrupted");
    (!added).then(|| text.to_string())
}

fn read_session(file: &Path, modified: SystemTime) -> Option<Session> {
    let id = file.file_stem()?.to_str()?.to_string();
    let mut folder = None;
    let mut first = None;
    let head = BufReader::new(File::open(file).ok()?.take(HEAD));
    for line in head.lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if folder.is_none() {
            folder = v["cwd"].as_str().map(PathBuf::from);
        }
        if first.is_none() {
            first = prompt(&v);
        }
        if folder.is_some() && first.is_some() {
            break;
        }
    }
    let first = first?;
    // The title the user gave, else the one made for it, the latest one.
    let mut tail = File::open(file).ok()?;
    let length = tail.metadata().ok()?.len();
    tail.seek(SeekFrom::Start(length.saturating_sub(TAIL)))
        .ok()?;
    let (mut given, mut made) = (None, None);
    for line in BufReader::new(tail).split(b'\n').map_while(Result::ok) {
        let Ok(v) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        match v["type"].as_str() {
            Some("custom-title") => given = v["customTitle"].as_str().map(str::to_string),
            Some("ai-title") => made = v["aiTitle"].as_str().map(str::to_string),
            _ => {}
        }
    }
    let title = given.or(made).unwrap_or(first);
    Some(Session {
        id,
        folder: folder?,
        title: title.split_whitespace().collect::<Vec<_>>().join(" "),
        modified,
        file: Some(file.to_path_buf()),
    })
}

/// The conversations of an account, the latest first: those of `folder`, or
/// all of them.
pub fn list(config: &Path, folder: Option<&Path>) -> Vec<Session> {
    let mut files: Vec<(SystemTime, PathBuf)> = std::fs::read_dir(config.join("projects"))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|project| std::fs::read_dir(project.path()).ok())
        .flatten()
        .filter_map(Result::ok)
        .filter(|f| f.path().extension().is_some_and(|e| e == "jsonl"))
        .filter_map(|f| Some((f.metadata().ok()?.modified().ok()?, f.path())))
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    files
        .into_iter()
        .take(if folder.is_some() { usize::MAX } else { MOST })
        .filter_map(|(modified, file)| read_session(&file, modified))
        .filter(|s| folder.is_none_or(|f| s.folder == f))
        .take(MOST)
        .collect()
}

/// A piece of a past conversation.
#[derive(Debug, Clone, PartialEq)]
pub enum Past {
    User {
        text: String,
        pictures: Vec<Picture>,
    },
    Claude(String),
    Thought(String),
    Tool(ToolUse),
    /// How a tool ended.
    Result {
        id: String,
        error: bool,
        text: String,
        data: Value,
    },
}

/// What was said in a conversation, its last `most` pieces, and the model
/// that answered last.
pub fn transcript(file: &Path, most: usize) -> Result<(Vec<Past>, Option<String>), String> {
    let reader = BufReader::new(File::open(file).map_err(|e| e.to_string())?);
    let mut past = std::collections::VecDeque::new();
    let mut model = None;
    let mut pieces = 0;
    // The list of what is to do is made of all that was said of it.
    let (mut lists, mut listed) = (std::collections::BTreeSet::new(), Vec::new());
    for line in reader.split(b'\n').map_while(Result::ok) {
        let Ok(v) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if v["isSidechain"].as_bool() == Some(true) {
            continue;
        }
        if v["type"] == "assistant" {
            let said = v["requestedModel"].as_str();
            let said = said.or_else(|| v["message"]["model"].as_str());
            // `<synthetic>`: written by the program, not by a model.
            if let Some(said) = said.filter(|m| !m.is_empty() && !m.starts_with('<')) {
                model = Some(said.to_string());
            }
        }
        let mut found = Vec::new();
        let pictures = if is_user(&v) {
            protocol::pictures(&v["message"]["content"])
        } else {
            Vec::new()
        };
        match prompt(&v) {
            Some(text) => found.push(Past::User { text, pictures }),
            None if !pictures.is_empty() => found.push(Past::User {
                text: String::new(),
                pictures,
            }),
            None => {}
        }
        let blocks = v["message"]["content"].as_array();
        for b in blocks.into_iter().flatten() {
            match (v["type"].as_str(), b["type"].as_str()) {
                (Some("assistant"), Some("text")) => {
                    if let Some(t) = b["text"].as_str().filter(|t| !t.trim().is_empty()) {
                        found.push(Past::Claude(t.to_string()));
                    }
                }
                (Some("assistant"), Some("thinking")) => {
                    if let Some(t) = b["thinking"].as_str().filter(|t| !t.trim().is_empty()) {
                        found.push(Past::Thought(t.to_string()));
                    }
                }
                (Some("assistant"), Some("tool_use")) => {
                    let tool = tool(
                        b["id"].as_str().unwrap_or_default(),
                        b["name"].as_str().unwrap_or_default(),
                        &b["input"],
                    );
                    if is_list(&tool) {
                        lists.insert(tool.id.clone());
                    }
                    found.push(Past::Tool(tool));
                }
                (Some("user"), Some("tool_result")) => {
                    let id = b["tool_use_id"].as_str().unwrap_or_default().to_string();
                    let error = b["is_error"] == true;
                    let data = if lists.contains(&id) {
                        v["toolUseResult"].clone()
                    } else {
                        Value::Null
                    };
                    found.push(Past::Result {
                        id,
                        text: protocol::text_of(&b["content"]),
                        error,
                        data,
                    });
                }
                _ => {}
            }
        }
        let count = found.len();
        past.extend(found);
        // How a tool ended is not a piece of its own.
        let is_piece = |p: &Past| !matches!(p, Past::Result { .. });
        pieces += past
            .iter()
            .skip(past.len() - count)
            .filter(|p| is_piece(p))
            .count();
        while pieces > most {
            let Some(old) = past.pop_front() else { break };
            pieces -= usize::from(is_piece(&old));
            let kept = match &old {
                Past::Tool(tool) => is_list(tool),
                Past::Result { id, .. } => lists.contains(id),
                _ => false,
            };
            if kept {
                listed.push(old);
            }
        }
    }
    listed.extend(past);
    Ok((listed, model))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write(config: &Path, project: &str, id: &str, lines: &[Value]) -> PathBuf {
        let dir = config.join("projects").join(project);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(format!("{id}.jsonl"));
        let text: Vec<String> = lines.iter().map(Value::to_string).collect();
        std::fs::write(&file, text.join("\n")).unwrap();
        file
    }

    fn user(cwd: &str, text: &str) -> Value {
        json!({"type": "user", "cwd": cwd, "message": {"content": text}})
    }

    #[test]
    fn conversations_are_listed_with_their_folder_and_title() {
        let config = tempfile::tempdir().unwrap();
        write(
            config.path(),
            "-a",
            "one",
            &[
                json!({"type": "queue-operation"}),
                user("/a", "<command-name>/clear</command-name>"),
                user("/a", "Fix\n  the bug"),
            ],
        );
        write(
            config.path(),
            "-b",
            "two",
            &[
                user("/b", "Hello"),
                json!({"type": "ai-title", "aiTitle": "Old"}),
                json!({"type": "ai-title", "aiTitle": "New title"}),
            ],
        );
        // Without a word of the user: nothing to take up again.
        write(
            config.path(),
            "-b",
            "empty",
            &[json!({"type": "queue-operation"})],
        );
        let all = list(config.path(), None);
        let mut titles: Vec<&str> = all.iter().map(|s| s.title.as_str()).collect();
        titles.sort();
        assert_eq!(titles, ["Fix the bug", "New title"]);
        let of_a = list(config.path(), Some(Path::new("/a")));
        assert_eq!(of_a.len(), 1);
        assert_eq!(
            (of_a[0].id.as_str(), of_a[0].folder.as_path()),
            ("one", Path::new("/a"))
        );
    }

    #[test]
    fn a_past_conversation_is_read_back() {
        let config = tempfile::tempdir().unwrap();
        let file = write(
            config.path(),
            "-a",
            "s",
            &[
                user("/a", "first"),
                json!({"type": "assistant", "message": {"model": "claude-old", "content": []}}),
                json!({"type": "assistant", "message": {"model": "claude-last", "content": [
                    {"type": "thinking", "thinking": "x"},
                    {"type": "text", "text": "answer"},
                    {"type": "tool_use", "id": "t", "name": "Bash", "input": {"command": "ls"}}]}}),
                json!({"type": "user", "message": {"content": [
                    {"type": "tool_result", "tool_use_id": "t", "is_error": true, "content": "no"}]}}),
                json!({"type": "user", "isSidechain": true, "message": {"content": "aside"}}),
                json!({"type": "assistant", "isSidechain": true, "message": {"model": "claude-aside"}}),
                json!({"type": "assistant", "message": {"model": "<synthetic>", "content": []}}),
            ],
        );
        let (past, model) = transcript(&file, 10).unwrap();
        assert_eq!(model.as_deref(), Some("claude-last"));
        assert_eq!(past.len(), 5);
        let first = Past::User {
            text: "first".into(),
            pictures: Vec::new(),
        };
        assert_eq!(past[0], first);
        assert_eq!(past[1], Past::Thought("x".into()));
        assert!(
            matches!(&past[4], Past::Result { id, error: true, text, .. } if id == "t" && text == "no")
        );
        // The last two, and how the last ended.
        assert_eq!(transcript(&file, 2).unwrap().0.len(), 3);
    }

    #[test]
    fn the_pictures_and_the_list_of_a_past_conversation_are_read_back() {
        let config = tempfile::tempdir().unwrap();
        let used = |id: &str, name: &str, input: Value| {
            json!({"type": "assistant", "message": {"content": [
                {"type": "tool_use", "id": id, "name": name, "input": input}]}})
        };
        let ended = |id: &str, data: Value| {
            json!({"type": "user", "toolUseResult": data, "message": {"content": [
                {"type": "tool_result", "tool_use_id": id, "content": "ok"}]}})
        };
        let picture = |data: &str| {
            json!({"type": "image", "source": {"type": "base64", "media_type": "image/png",
                                               "data": data}})
        };
        let file = write(
            config.path(),
            "-a",
            "s",
            &[
                used("1", "TaskCreate", json!({"subject": "One"})),
                ended("1", json!({"task": {"id": "1", "subject": "One"}})),
                used("2", "TaskCreate", json!({"subject": "Two"})),
                ended("2", json!({"task": {"id": "2", "subject": "Two"}})),
                used(
                    "3",
                    "TaskUpdate",
                    json!({"taskId": "1", "status": "completed"}),
                ),
                ended("3", json!({"success": true})),
                used("4", "Bash", json!({"command": "ls"})),
                ended("4", json!({"stdout": "ok"})),
                json!({"type": "user", "message": {"content": [picture("aGk=")]}}),
                json!({"type": "user", "isMeta": true, "message": {"content": [picture("bm8=")]}}),
            ],
        );
        let (past, _) = transcript(&file, 2).unwrap();
        let mut chat = crate::chat::Chat::default();
        chat.restore(past, config.path());
        let todos: Vec<_> = chat
            .todos
            .iter()
            .map(|t| (t.text.as_str(), t.progress))
            .collect();
        use crate::agent::Progress;
        assert_eq!(todos, [("One", Progress::Done), ("Two", Progress::Todo)]);
        let n = chat.entries.len();
        assert!(
            matches!(&chat.entries[n - 2], crate::chat::Entry::Tool { output, .. } if output == "ok")
        );
        let crate::chat::Entry::User(said) = &chat.entries[n - 1] else {
            panic!("{:?}", chat.entries);
        };
        assert_eq!(std::fs::read(&said.pictures[0]).unwrap(), b"hi");
    }
}
