//! The manifest as the editor reads it, and the words of the plugin.

use std::collections::BTreeSet;
use std::path::Path;

fn read(path: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap()
}

#[test]
fn the_manifest_is_good_with_a_panel_at_the_right() {
    use ardoise_plugin::manifest::{Location, Manifest};
    let manifest = Manifest::parse(&read("plugin.json")).unwrap();
    assert_eq!(manifest.version, env!("CARGO_PKG_VERSION"));
    let panel = &manifest.contributes.panels[0];
    assert_eq!(panel.location, Location::Right);
    let icon = panel.icon.as_deref().unwrap_or_default();
    assert!(
        icon.chars().count() == 1
            && ('\u{e000}'..='\u{f8ff}').contains(&icon.chars().next().unwrap())
    );
}

#[test]
fn every_word_is_said_in_every_language() {
    let commands = ["show", "new", "stop", "send_file", "send_lines"];
    let mut used = BTreeSet::new();
    for dir in ["src", "src/acp", "src/app", "src/claude"] {
        for entry in std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join(dir)).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            for part in std::fs::read_to_string(path)
                .unwrap()
                .split("\"ai.")
                .skip(1)
            {
                let name: String = part
                    .chars()
                    .take_while(|c| c.is_ascii_lowercase() || *c == '_')
                    .collect();
                // The ids of the commands are not words (but those that are).
                let command =
                    commands.contains(&name.as_str()) && !["stop"].contains(&name.as_str());
                if part[name.len()..].starts_with('"') && !command {
                    used.insert(format!("ai.{name}"));
                }
            }
        }
    }
    assert!(used.len() > 40, "{used:?}");
    let words = |language: &str| -> BTreeSet<String> {
        serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&read(&format!(
            "locales/{language}.json"
        )))
        .unwrap()
        .keys()
        .cloned()
        .collect()
    };
    for language in ["en", "fr"] {
        let missing: Vec<_> = used.difference(&words(language)).cloned().collect();
        assert!(missing.is_empty(), "{language} lacks {missing:?}");
        let unused: Vec<_> = words(language).difference(&used).cloned().collect();
        assert!(unused.is_empty(), "{language}: never said {unused:?}");
    }
}
