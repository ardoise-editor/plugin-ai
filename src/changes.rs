//! The files the assistant changed during a conversation: what each held
//! before it, to mark what changed and compare.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;

use crate::agent::{Diff, Kind, Request, ToolUse};

/// The most a file holds to be opened and compared.
pub const MOST: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum Before {
    /// The assistant made it.
    New,
    /// What it held before the first change of the conversation.
    Text(String),
    /// Changed by a command: what it held isn't known.
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub path: PathBuf,
    /// The first line changed the last time, from 1.
    pub line: usize,
}

#[derive(Debug, Default)]
pub struct Changes {
    pub files: BTreeMap<PathBuf, Before>,
}

/// The first line a patch changes, from 1.
fn first_line(patch: &Value) -> Option<usize> {
    let hunk = patch.as_array()?.first()?;
    let start = hunk["newStart"].as_u64()? as usize;
    let before = hunk["lines"]
        .as_array()?
        .iter()
        .take_while(|l| l.as_str().is_some_and(|l| l.starts_with(' ')))
        .count();
    Some((start + before).max(1))
}

/// The changes of each file, in the order the files come.
fn by_file(diffs: &[Diff]) -> Vec<(&Path, Vec<&Diff>)> {
    let mut files: Vec<(&Path, Vec<&Diff>)> = Vec::new();
    for diff in diffs {
        match files.iter_mut().find(|(path, _)| *path == diff.path) {
            Some((_, of)) => of.push(diff),
            None => files.push((&diff.path, vec![diff])),
        }
    }
    files
}

/// `text` with `from` made `to`: an agent says the whole of a file or a
/// piece of it. None: it isn't there, or there are several.
fn replaced(text: &str, from: &str, to: &str) -> Option<String> {
    if text == from {
        return Some(to.to_string());
    }
    (!from.is_empty() && text.matches(from).count() == 1).then(|| text.replacen(from, to, 1))
}

/// What a file held before the changes made to it, from what it holds now.
fn undone(now: &str, diffs: &[&Diff]) -> Before {
    let mut text = now.to_string();
    for diff in diffs.iter().rev() {
        let Some(old) = &diff.old else {
            return Before::New;
        };
        match replaced(&text, &diff.new, old) {
            Some(before) => text = before,
            None => return Before::Unknown,
        }
    }
    Before::Text(text)
}

impl Changes {
    /// What a tool that ended well changed, as an agent says it.
    pub fn diffs_done(&mut self, diffs: &[Diff]) -> Vec<Change> {
        by_file(diffs)
            .into_iter()
            .map(|(path, diffs)| {
                let now = std::fs::read_to_string(path).unwrap_or_default();
                let before = undone(&now, &diffs);
                let line = match &before {
                    Before::Text(text) => changed_line(text, &now),
                    _ => 1,
                };
                // Only the first one counts, as below.
                self.files.entry(path.to_path_buf()).or_insert(before);
                Change {
                    path: path.to_path_buf(),
                    line,
                }
            })
            .collect()
    }

    /// What a tool of Claude that ended well changed. `data` is what it gave
    /// besides its text: the file as it was.
    pub fn tool_done(&mut self, tool: &ToolUse, data: &Value) -> Option<Change> {
        if tool.kind != Kind::Write {
            return None;
        }
        let path = data["filePath"]
            .as_str()
            .or_else(|| data["notebook_path"].as_str())
            .or_else(|| tool.input["file_path"].as_str())
            .or_else(|| tool.input["notebook_path"].as_str())?;
        let path = PathBuf::from(path);
        let before = match (data.get("originalFile"), data["type"].as_str()) {
            (Some(Value::String(text)), _) => Before::Text(text.clone()),
            (Some(Value::Null), _) | (_, Some("create")) => Before::New,
            _ => Before::Unknown,
        };
        // Only the first one counts: what the file held before it all.
        self.files.entry(path.clone()).or_insert(before);
        Some(Change {
            line: first_line(&data["structuredPatch"]).unwrap_or(1),
            path,
        })
    }

    /// What a command changed: the files it named that are no longer as
    /// they were, then the others written meanwhile.
    pub fn command_done(&mut self, held: Snapshot, written: Vec<PathBuf>) -> Vec<Change> {
        let mut found: Vec<Change> = Vec::new();
        for (path, before) in held {
            let Ok(now) = std::fs::read_to_string(&path) else {
                continue;
            };
            if before.as_deref() == Some(now.as_str()) {
                continue;
            }
            let line = changed_line(before.as_deref().unwrap_or_default(), &now);
            let before = before.map_or(Before::New, Before::Text);
            self.files.entry(path.clone()).or_insert(before);
            found.push(Change { path, line });
        }
        for path in written {
            if !found.iter().any(|c| c.path == path) {
                // Read too late to know what it held: named and already
                // written, or not named at all.
                self.files.entry(path.clone()).or_insert(Before::Unknown);
                found.push(Change { path, line: 1 });
            }
        }
        found
    }
}

/// What a permission asked would make of the files, to show it before it is
/// allowed: (before, after) for each. Empty: it can't be told.
pub fn previews(request: &Request) -> Vec<(PathBuf, String, String)> {
    if request.diffs.is_empty() {
        return preview(&request.tool.name, &request.tool.input)
            .into_iter()
            .collect();
    }
    by_file(&request.diffs)
        .into_iter()
        .map(|(path, diffs)| {
            let small = std::fs::metadata(path).is_ok_and(|m| m.len() <= MOST);
            let before = small
                .then(|| std::fs::read_to_string(path).ok())
                .flatten()
                .unwrap_or_default();
            let after = diffs
                .iter()
                .try_fold(before.clone(), |text, d| match &d.old {
                    Some(old) => replaced(&text, old, &d.new),
                    None => Some(d.new.clone()),
                });
            match after {
                Some(after) => (path.to_path_buf(), before, after),
                // Not found in the file: the pieces as they are said.
                None => {
                    let join = |piece: &dyn Fn(&Diff) -> String| {
                        diffs
                            .iter()
                            .map(|d| piece(d))
                            .collect::<Vec<_>>()
                            .join("\n")
                    };
                    (
                        path.to_path_buf(),
                        join(&|d| d.old.clone().unwrap_or_default()),
                        join(&|d| d.new.clone()),
                    )
                }
            }
        })
        .collect()
}

/// The same for a tool of Claude.
fn preview(tool: &str, input: &Value) -> Option<(PathBuf, String, String)> {
    let path = PathBuf::from(input["file_path"].as_str()?);
    let meta = std::fs::metadata(&path).ok();
    if meta.is_some_and(|m| m.len() > MOST) {
        return None;
    }
    let before = std::fs::read_to_string(&path).unwrap_or_default();
    let replace = |text: &str, edit: &Value| -> Option<String> {
        let old = edit["old_string"].as_str()?;
        let new = edit["new_string"].as_str()?;
        if old.is_empty() {
            return Some(new.to_string());
        }
        text.contains(old).then(|| {
            if edit["replace_all"] == true {
                text.replace(old, new)
            } else {
                text.replacen(old, new, 1)
            }
        })
    };
    let after = match tool {
        "Write" => input["content"].as_str()?.to_string(),
        "Edit" => replace(&before, input)?,
        "MultiEdit" => input["edits"]
            .as_array()?
            .iter()
            .try_fold(before.clone(), |text, edit| replace(&text, edit))?,
        _ => return None,
    };
    Some((path, before, after))
}

// A command (`sed -i`, `>> .env`, a script) says nothing of what it wrote:
// the files it names are read before it ends, and the folder is looked at
// for those written since. Git is not asked: it would not tell of the files
// it ignores, a `.env` among them.

/// The most files a command names that are kept.
const NAMED: usize = 40;
/// The most entries of a folder looked at after a command, and the longest
/// it takes: the home folder is huge.
const ENTRIES: usize = 40_000;
const LOOK: Duration = Duration::from_millis(800);
/// The most files a look gives.
const FOUND: usize = 30;
/// Folders of tools and of what is built: written all the time, never what
/// the user watches.
pub const SKIPPED: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "vendor",
    "dist",
    "build",
    ".venv",
    "venv",
    "__pycache__",
    ".cache",
    ".next",
    "coverage",
];

/// The files a command names: its words, looked for from the folder and from
/// those it goes to with `cd`. A word that names no file yet is kept if it
/// looks like one: the command may make it.
pub fn named(command: &str, folder: &Path, home: &Path) -> Vec<PathBuf> {
    let words: Vec<&str> = command
        .split(|c: char| c.is_whitespace() || "\"'`;|&()<>{}=,".contains(c))
        .filter(|w| !w.is_empty())
        .collect();
    let place = |word: &str, from: &Path| match word.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => from.join(word),
    };
    let mut folders = vec![folder.to_path_buf()];
    for pair in words.windows(2) {
        if pair[0] == "cd" {
            let from = folders.last().cloned().unwrap_or_default();
            folders.push(place(pair[1], &from));
        }
    }
    let mut found: Vec<PathBuf> = Vec::new();
    for word in words {
        if word.starts_with('-') || word.contains(['$', '*', '?']) {
            continue;
        }
        // Where it is, else where it may be made: the last folder gone to.
        let existing = folders
            .iter()
            .rev()
            .map(|f| place(word, f))
            .find(|p| p.is_file());
        let path = existing.or_else(|| {
            let name = Path::new(word).file_name()?.to_str()?;
            let looks = name.contains('.') && name.chars().any(|c| c.is_ascii_alphabetic());
            let path = place(word, folders.last()?);
            (looks && !path.exists() && path.parent()?.is_dir()).then_some(path)
        });
        if let Some(path) = path {
            if !found.contains(&path) && found.len() < NAMED {
                found.push(path);
            }
        }
    }
    found
}

/// What the files hold now (none: not there). Those that can't be shown are
/// left out.
pub fn snapshot(paths: Vec<PathBuf>) -> Snapshot {
    paths
        .into_iter()
        .filter_map(|path| {
            if !path.exists() {
                return Some((path, None));
            }
            let text = openable(&path).then(|| std::fs::read_to_string(&path).ok())??;
            Some((path, Some(text)))
        })
        .collect()
}

pub type Snapshot = Vec<(PathBuf, Option<String>)>;

/// The files of a folder written since `since`, the nearest first. Logs are
/// left out: something else may be writing them.
pub fn written_since(folder: &Path, since: SystemTime) -> Vec<PathBuf> {
    let start = Instant::now();
    let mut queue = std::collections::VecDeque::from([folder.to_path_buf()]);
    let mut found = Vec::new();
    let mut seen = 0;
    while let Some(dir) = queue.pop_front() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            seen += 1;
            if seen > ENTRIES || found.len() >= FOUND || start.elapsed() > LOOK {
                return found;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            if kind.is_dir() {
                // Hidden folders too: those of tools; hidden files are kept.
                if !SKIPPED.contains(&name.as_str()) && !name.starts_with('.') {
                    queue.push_back(entry.path());
                }
            } else if kind.is_file()
                && !name.ends_with(".log")
                && entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .is_ok_and(|m| m > since)
            {
                found.push(entry.path());
            }
        }
    }
    found
}

/// The first line that differs, from 1.
pub fn changed_line(before: &str, after: &str) -> usize {
    let same = before
        .lines()
        .zip(after.lines())
        .take_while(|(a, b)| a == b)
        .count();
    (same + 1).min(after.lines().count().max(1))
}

/// Whether a file can be shown in the editor: text, and not too big.
pub fn openable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= MOST)
        && std::fs::read(path).is_ok_and(|b| std::str::from_utf8(&b).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool(name: &str, input: Value) -> ToolUse {
        crate::claude::protocol::tool("t", name, &input)
    }

    #[test]
    fn what_a_file_held_first_is_kept() {
        let mut changes = Changes::default();
        let edit = tool("Edit", json!({"file_path": "/a"}));
        let patch = json!([{"newStart": 3, "lines": [" x", " y", "-old", "+new"]}]);
        let change = changes
            .tool_done(
                &edit,
                &json!({"filePath": "/a", "originalFile": "one", "structuredPatch": patch}),
            )
            .unwrap();
        assert_eq!(change.line, 5);
        changes.tool_done(&edit, &json!({"filePath": "/a", "originalFile": "two"}));
        assert_eq!(changes.files[Path::new("/a")], Before::Text("one".into()));
        let write = tool("Write", json!({"file_path": "/n"}));
        changes.tool_done(
            &write,
            &json!({"type": "create", "filePath": "/n", "originalFile": null}),
        );
        assert_eq!(changes.files[Path::new("/n")], Before::New);
        assert!(changes
            .tool_done(&tool("Read", json!({"file_path": "/r"})), &json!({}))
            .is_none());
    }

    #[test]
    fn an_edit_is_shown_before_it_is_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a");
        std::fs::write(&file, "x x y").unwrap();
        let input = |extra: Value| {
            let mut v = json!({"file_path": file});
            v.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            v
        };
        let (_, before, after) = preview(
            "Edit",
            &input(json!({"old_string": "x", "new_string": "z"})),
        )
        .unwrap();
        assert_eq!((before.as_str(), after.as_str()), ("x x y", "z x y"));
        let all = input(
            json!({"edits": [{"old_string": "x", "new_string": "z", "replace_all": true},
                                         {"old_string": "y", "new_string": "w"}]}),
        );
        assert_eq!(preview("MultiEdit", &all).unwrap().2, "z z w");
        assert_eq!(
            preview("Write", &input(json!({"content": "new"})))
                .unwrap()
                .2,
            "new"
        );
        assert!(preview(
            "Edit",
            &input(json!({"old_string": "absent", "new_string": "z"}))
        )
        .is_none());
    }

    #[test]
    fn what_an_agent_says_it_changed_is_undone_to_compare() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a");
        let diff = |old: Option<&str>, new: &str| Diff {
            path: file.clone(),
            old: old.map(String::from),
            new: new.into(),
        };
        let before = |diffs: &[Diff]| {
            let mut changes = Changes::default();
            let found = changes.diffs_done(diffs);
            (changes.files[&file].clone(), found[0].line, found.len())
        };
        // Before it is made: pieces, the whole, or what can't be placed.
        std::fs::write(&file, "one\ntwo\nthree\n").unwrap();
        let pieces = [diff(Some("two"), "2"), diff(Some("three"), "3")];
        let asked = |diffs: &[Diff]| {
            previews(&Request {
                diffs: diffs.to_vec(),
                ..Request::default()
            })
            .remove(0)
        };
        assert_eq!(asked(&pieces).2, "one\n2\n3\n");
        assert_eq!(asked(&[diff(Some("one\ntwo\nthree\n"), "all")]).2, "all");
        assert_eq!(asked(&[diff(Some("absent"), "new")]).1, "absent");
        // Once made.
        std::fs::write(&file, "one\n2\n3\n").unwrap();
        let text = Before::Text("one\ntwo\nthree\n".into());
        assert_eq!(before(&pieces), (text.clone(), 2, 1));
        let whole = [diff(Some("one\ntwo\nthree\n"), "one\n2\n3\n")];
        assert_eq!(before(&whole), (text, 2, 1));
        assert_eq!(before(&[diff(None, "one\n2\n3\n")]).0, Before::New);
        assert_eq!(before(&[diff(Some("x"), "\n")]).0, Before::Unknown);
    }

    #[test]
    fn the_files_a_command_names_are_found_where_it_goes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("apps/api")).unwrap();
        std::fs::write(root.join(".env"), "A=1").unwrap();
        std::fs::write(root.join("apps/api/.env"), "B=1").unwrap();
        let home = Path::new("/home/x");
        assert_eq!(
            named("{ echo; echo \"C=3\"; } >> .env", root, home),
            [root.join(".env")]
        );
        let found = named(
            "cd apps/api && sed -i 's/B=1/B=2/' .env > out.txt",
            root,
            home,
        );
        assert_eq!(
            found,
            [root.join("apps/api/.env"), root.join("apps/api/out.txt")]
        );
        assert!(named("find . -name '*.env' | wc -l", root, home).is_empty());
        assert!(named("echo 1.5 $FILE.txt", root, home).is_empty());
    }

    #[test]
    fn what_a_command_wrote_is_seen_ignored_files_included() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("node_modules")).unwrap();
        std::fs::create_dir_all(root.join("sub/.hidden")).unwrap();
        std::fs::write(root.join(".gitignore"), ".env\n").unwrap();
        std::fs::write(root.join(".env"), "A=1\n").unwrap();
        let held = snapshot(vec![root.join(".env"), root.join("new.txt")]);
        std::thread::sleep(Duration::from_millis(30));
        let since = SystemTime::now();
        std::thread::sleep(Duration::from_millis(30));
        std::fs::write(root.join(".env"), "A=1\nB=2\n").unwrap();
        std::fs::write(root.join("new.txt"), "n").unwrap();
        for quiet in ["node_modules/x.js", "sub/.hidden/y", "server.log"] {
            std::fs::write(root.join(quiet), "n").unwrap();
        }
        std::fs::write(root.join("sub/other.txt"), "n").unwrap();
        let mut written = written_since(root, since);
        written.sort();
        assert_eq!(
            written,
            [
                root.join(".env"),
                root.join("new.txt"),
                root.join("sub/other.txt")
            ]
        );
        let mut changes = Changes::default();
        let found = changes.command_done(held, written);
        assert_eq!(found.len(), 3);
        assert_eq!(
            found[0],
            Change {
                path: root.join(".env"),
                line: 2
            }
        );
        assert_eq!(
            changes.files[&root.join(".env")],
            Before::Text("A=1\n".into())
        );
        assert_eq!(changes.files[&root.join("new.txt")], Before::New);
        assert_eq!(changes.files[&root.join("sub/other.txt")], Before::Unknown);
        // Nothing changed: nothing said.
        let held = snapshot(vec![root.join(".env")]);
        assert!(changes.command_done(held, Vec::new()).is_empty());
        assert!(openable(&root.join(".env")) && !openable(root));
    }
}
