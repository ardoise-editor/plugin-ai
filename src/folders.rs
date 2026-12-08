//! The folders a conversation can be held in: the home folder (the first
//! one), the projects, the folders of the files open and the repositories
//! they are in, and the one picked by hand.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use rust_i18n::t;

/// The repository a folder is in; the home folder is not looked at as one.
fn repository(folder: &Path, home: &Path) -> Option<PathBuf> {
    folder
        .ancestors()
        .take_while(|dir| *dir != home && dir.parent().is_some())
        .find(|dir| dir.join(".git").exists())
        .map(Path::to_path_buf)
}

/// `~/code` for a folder of the home folder.
pub fn short(folder: &Path, home: &Path) -> String {
    match folder.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => folder.display().to_string(),
    }
}

/// The same with its last folder only, `~/…/shop`.
pub fn brief(folder: &Path, home: &Path) -> String {
    let path = short(folder, home);
    match (path.split_once('/'), path.rsplit_once('/')) {
        (Some((root, first)), Some((_, last))) if first != last => format!("{root}/…/{last}"),
        _ => path,
    }
}

/// Each folder once, with how the list names it, in the order offered.
pub fn choices(
    home: &Path,
    projects: &[PathBuf],
    open: &BTreeSet<PathBuf>,
    current: Option<&Path>,
) -> Vec<(String, PathBuf)> {
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    let mut add = |kind: &str, folder: &Path| {
        if !found.iter().any(|(_, f)| f == folder) {
            let name = format!("{kind} · {}", short(folder, home));
            found.push((name, folder.to_path_buf()));
        }
    };
    add(&t!("ai.folder_home"), home);
    for project in projects {
        add(&t!("ai.folder_project"), project);
    }
    // The open files by their folder.
    let mut folders: BTreeMap<&Path, Vec<String>> = BTreeMap::new();
    for file in open {
        if let (Some(folder), Some(name)) = (file.parent(), file.file_name()) {
            folders
                .entry(folder)
                .or_default()
                .push(name.to_string_lossy().into_owned());
        }
    }
    for folder in folders.keys() {
        if let Some(root) = repository(folder, home) {
            add(&t!("ai.folder_repository"), &root);
        }
    }
    for (folder, mut files) in folders {
        if files.len() > 2 {
            files.truncate(2);
            files.push("…".into());
        }
        // The names first: a long path is cut at its end in the list.
        let kind = format!("{} ({})", t!("ai.folder_files"), files.join(", "));
        add(&kind, folder);
    }
    // That of a past conversation, or picked by hand.
    if let Some(current) = current {
        add(&t!("ai.folder_other"), current);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_home_comes_first_then_projects_repositories_and_open_files() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let repo = home.join("code/shop");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        let open: BTreeSet<PathBuf> = ["a.rs", "b.rs", "c.rs"]
            .iter()
            .map(|f| repo.join("src").join(f))
            .chain([home.join("notes.txt"), PathBuf::from("/etc/hosts")])
            .collect();
        let projects = [home.join("work")];
        let current = PathBuf::from("/srv/app");
        let found = choices(home, &projects, &open, Some(&current));
        let paths: Vec<&Path> = found.iter().map(|(_, p)| p.as_path()).collect();
        let src = repo.join("src");
        assert_eq!(
            paths[..3],
            [home, &projects[0], &repo],
            "the home, the projects, the repositories"
        );
        assert!(paths.contains(&src.as_path()) && paths.contains(&Path::new("/etc")));
        assert_eq!(paths.last(), Some(&current.as_path()));
        assert_eq!(paths.len(), 6, "each folder once: {paths:?}");
        let name = |path: &Path| &found.iter().find(|(_, p)| p == path).unwrap().0;
        assert!(name(home).ends_with("· ~"), "{}", name(home));
        assert!(name(&repo).ends_with("~/code/shop"), "{}", name(&repo));
        assert!(
            name(&src).contains("(a.rs, b.rs, …) · ~/"),
            "{}",
            name(&src)
        );
        assert_eq!(choices(home, &[], &BTreeSet::new(), Some(home)).len(), 1);
        let brief = |path: &str| brief(&home.join(path), home);
        assert_eq!(brief(""), "~");
        assert_eq!(brief("code"), "~/code");
        assert_eq!(brief("code/a/shop"), "~/…/shop");
        assert_eq!(brief("/etc"), "/etc");
        assert_eq!(brief("/srv/www/app"), "/…/app");
    }
}
