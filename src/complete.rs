//! What may come at the cursor of the field: the commands of the assistant
//! after a `/` that begins the message, the files of the folder after a `@`.

use std::collections::{BTreeSet, VecDeque};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ardoise_plugin::protocol::{CompletionItem, Completions};

use crate::agent::Slash;
use crate::mention;

/// The most offered.
const OFFERED: usize = 40;
/// How far a folder that Git doesn't follow is looked at.
const FILES: usize = 20_000;
const LOOK: Duration = Duration::from_millis(700);

/// The word that ends at the cursor, and where it begins (in characters).
fn word(text: &str, offset: usize) -> (usize, String) {
    let before: Vec<char> = text.chars().take(offset).collect();
    let start = before.iter().rposition(|c| c.is_whitespace());
    let start = start.map_or(0, |at| at + 1);
    (start, before[start..].iter().collect())
}

/// What is looked for at the cursor.
#[derive(Debug, PartialEq)]
pub enum Wanted {
    Command(String),
    File(String),
}

pub fn wanted(text: &str, offset: usize) -> Option<(usize, Wanted)> {
    let (start, word) = word(text, offset);
    if let Some(name) = word.strip_prefix('/') {
        let first = text.chars().take(start).all(char::is_whitespace);
        return first.then(|| (start, Wanted::Command(name.to_lowercase())));
    }
    let name = word.strip_prefix('@')?;
    let name = name.trim_start_matches('"').to_lowercase();
    Some((start, Wanted::File(name)))
}

fn found(from: usize, items: Vec<CompletionItem>) -> Completions {
    Completions {
        items,
        from: Some(from),
    }
}

/// The best first: what `rank` gives the least; none is left out.
fn best<T>(all: impl Iterator<Item = T>, rank: impl Fn(&T) -> Option<(usize, usize)>) -> Vec<T> {
    let mut ranked: Vec<_> = all.filter_map(|one| Some((rank(&one)?, one))).collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked
        .into_iter()
        .take(OFFERED)
        .map(|(_, one)| one)
        .collect()
}

pub fn commands(from: usize, name: &str, commands: &[Slash]) -> Completions {
    let ranked = best(commands.iter(), |c| {
        let at = c.name.to_lowercase().find(name)?;
        Some((usize::from(at > 0), 0))
    });
    let item = |c: &Slash| {
        let about = match c.hint.as_str() {
            "" => c.about.clone(),
            hint => format!("{hint} — {}", c.about),
        };
        let about = about.split_whitespace().collect::<Vec<_>>().join(" ");
        let short: String = about.chars().take(70).collect();
        CompletionItem {
            label: format!("/{}", c.name),
            insert: Some(format!("/{} ", c.name)),
            detail: if short.len() < about.len() {
                format!("{short}…")
            } else {
                about
            },
        }
    };
    found(from, ranked.into_iter().map(item).collect())
}

/// `files`: from the folder, those of folders end with `/`.
pub fn files(from: usize, name: &str, files: &[String]) -> Completions {
    let ranked = best(files.iter(), |path| {
        let path = path.to_lowercase();
        let whole = path.trim_end_matches('/');
        let last = whole.rsplit('/').next().unwrap_or(whole);
        let rank = if path.starts_with(name) {
            0
        } else if last.starts_with(name) {
            1
        } else if last.contains(name) {
            2
        } else if path.contains(name) {
            3
        } else {
            return None;
        };
        // Those near the folder first.
        Some((rank, whole.matches('/').count() * 1000 + whole.len()))
    });
    let item = |path: &String| CompletionItem {
        label: path.clone(),
        insert: Some(format!("{} ", mention::named(path))),
        detail: String::new(),
    };
    found(from, ranked.into_iter().map(item).collect())
}

/// The files of a folder and its folders: those Git follows or would, else
/// those found in a moment.
pub fn look(folder: &Path) -> Vec<String> {
    let files = followed(folder).unwrap_or_else(|| walked(folder));
    let mut all = BTreeSet::new();
    for file in files {
        let mut parent = file.as_str();
        while let Some((folder, _)) = parent.rsplit_once('/') {
            if !all.insert(format!("{folder}/")) {
                break;
            }
            parent = folder;
        }
        all.insert(file);
    }
    all.into_iter().collect()
}

fn followed(folder: &Path) -> Option<Vec<String>> {
    let out = Command::new("git")
        // A repository may name a program to run here.
        .args(["-c", "core.fsmonitor=false", "ls-files", "-z"])
        .args(["--cached", "--others", "--exclude-standard"])
        .current_dir(folder)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let files: Vec<String> = out
        .stdout
        .split(|b| *b == 0)
        .filter(|f| !f.is_empty())
        .map(|f| String::from_utf8_lossy(f).into_owned())
        .collect();
    // None: a folder a repository above ignores.
    (out.status.success() && !files.is_empty()).then_some(files)
}

fn walked(folder: &Path) -> Vec<String> {
    let start = Instant::now();
    let mut found = Vec::new();
    let mut queue = VecDeque::from([String::new()]);
    while let Some(dir) = queue.pop_front() {
        let Ok(entries) = std::fs::read_dir(folder.join(&dir)) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            if found.len() >= FILES || start.elapsed() > LOOK {
                return found;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = format!("{dir}{name}");
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => {
                    if !name.starts_with('.') && !crate::changes::SKIPPED.contains(&name.as_str()) {
                        queue.push_back(format!("{path}/"));
                    }
                }
                Ok(_) => found.push(path),
                Err(_) => {}
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(found: Completions) -> Vec<String> {
        found.items.into_iter().map(|i| i.label).collect()
    }

    #[test]
    fn what_is_looked_for_depends_on_the_word_at_the_cursor() {
        let command = |name: &str| Wanted::Command(name.into());
        let file = |name: &str| Wanted::File(name.into());
        assert_eq!(wanted("/", 1), Some((0, command(""))));
        assert_eq!(wanted("\n /Mod", 6), Some((2, command("mod"))));
        assert_eq!(wanted("do /mod", 7), None, "not a command there");
        assert_eq!(wanted("é @src/M é", 8), Some((2, file("src/m"))));
        assert_eq!(wanted("@\"my", 4), Some((0, file("my"))));
        assert_eq!(wanted("word", 4), None);
    }

    #[test]
    fn the_commands_that_begin_so_come_first() {
        let all = ["compact", "model", "remodel", "cost"].map(|name| Slash {
            name: name.into(),
            about: "About\n it".into(),
            hint: if name == "model" { "[name]" } else { "" }.into(),
        });
        let found = commands(0, "mod", &all);
        assert_eq!(found.items[0].detail, "[name] — About it");
        assert_eq!(found.items[0].insert.as_deref(), Some("/model "));
        assert_eq!(labels(found), ["/model", "/remodel"]);
        assert_eq!(commands(0, "", &all).items.len(), 4);
    }

    #[test]
    fn the_files_of_the_folder_are_offered_by_their_name() {
        let dir = tempfile::tempdir().unwrap();
        for file in [
            "src/main.rs",
            "src/app/domain.rs",
            "docs/my notes.md",
            "target/main.o",
            "main.txt",
        ] {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        let all = look(dir.path());
        assert!(!all.iter().any(|f| f.starts_with("target")), "{all:?}");
        assert_eq!(
            labels(files(0, "main", &all)),
            ["main.txt", "src/main.rs", "src/app/domain.rs"]
        );
        assert_eq!(labels(files(0, "src/a", &all))[0], "src/app/");
        let spaced = files(3, "my", &all);
        assert_eq!(spaced.from, Some(3));
        assert_eq!(
            spaced.items[0].insert.as_deref(),
            Some("@\"docs/my notes.md\" ")
        );
        // With Git: what it ignores is not offered.
        let git = |args: &[&str]| {
            let mut command = Command::new("git");
            let done = command.args(args).current_dir(dir.path()).output();
            assert!(done.unwrap().status.success());
        };
        git(&["init", "-q"]);
        std::fs::write(dir.path().join(".gitignore"), "target\n*.txt\n").unwrap();
        let all = look(dir.path());
        assert!(all.contains(&"src/main.rs".to_string()), "{all:?}");
        assert!(!all.contains(&"main.txt".to_string()), "{all:?}");
    }
}
