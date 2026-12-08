//! How a file or some of its lines are named to Claude Code: `@src/a.rs`,
//! `@src/a.rs#L3-7`.

use std::path::Path;

pub fn mention(path: &Path, folder: Option<&Path>, lines: Option<(usize, usize)>) -> String {
    let relative = folder
        .and_then(|f| path.strip_prefix(f).ok())
        .filter(|p| !p.as_os_str().is_empty());
    let mut name = relative.unwrap_or(path).display().to_string();
    if path.is_dir() {
        name.push('/');
    }
    let lines = match lines {
        Some((first, last)) if last > first => format!("#L{first}-{last}"),
        Some((line, _)) => format!("#L{line}"),
        None => String::new(),
    };
    named(&format!("{name}{lines}"))
}

/// A name with a space is kept together by quotes.
pub fn named(name: &str) -> String {
    if name.contains(char::is_whitespace) {
        format!("@\"{name}\"")
    } else {
        format!("@{name}")
    }
}

/// The text of the field with a mention added at its end.
pub fn added(draft: &str, mention: &str) -> String {
    let space = if draft.is_empty() || draft.ends_with(char::is_whitespace) {
        ""
    } else {
        " "
    };
    format!("{draft}{space}{mention} ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_named_from_the_folder_of_the_conversation() {
        let folder = Some(Path::new("/p"));
        assert_eq!(mention(Path::new("/p/src/a.rs"), folder, None), "@src/a.rs");
        assert_eq!(mention(Path::new("/p/a"), folder, Some((3, 7))), "@a#L3-7");
        assert_eq!(mention(Path::new("/p/a"), folder, Some((3, 3))), "@a#L3");
        assert_eq!(mention(Path::new("/q/a"), folder, None), "@/q/a");
        assert_eq!(
            mention(Path::new("/p/my file"), folder, None),
            "@\"my file\""
        );
        assert_eq!(added("", "@a"), "@a ");
        assert_eq!(added("Look at", "@a"), "Look at @a ");
        assert_eq!(added("x\n", "@a"), "x\n@a ");
    }
}
