//! Preferences › Plugins › AI: the assistants in a list, and for the one
//! chosen what can be set.

use ardoise_plugin::protocol::UiEvent;
use ardoise_plugin::ui::*;
use rust_i18n::t;

use crate::acp::agents::{self, AcpAgent, Known, KNOWN};
use crate::claude::accounts;
use crate::config::{self, Config, Profile, CLAUDE};
use crate::state::State;
use crate::ui::visible;

const CLAUDE_INSTALL: &str = "curl -fsSL https://claude.ai/install.sh | bash";

fn known(name: &str) -> Option<&'static Known> {
    KNOWN.iter().find(|k| k.name == name)
}

/// The command that installs an assistant.
pub fn install(name: &str) -> Option<&'static str> {
    match name {
        CLAUDE => Some(CLAUDE_INSTALL),
        _ => known(name).map(|k| k.install),
    }
}

/// Whether an action is something typed.
pub fn is_field(action: &str) -> bool {
    let what = action.split('|').next().unwrap_or_default();
    (what == "model" && !action.contains('|'))
        || matches!(
            what,
            "extra_args" | "program" | "args" | "env" | "name" | "dir"
        )
        || matches!(what, "account.name" | "account.env" | "account.program")
}

/// The accounts of an AI before the user says anything.
fn found_accounts(state: &State, ai: &str) -> Vec<Profile> {
    if ai == CLAUDE {
        let config = state.draft_configs.get(ai).cloned().unwrap_or_default();
        accounts::found(&state.home, &config)
    } else {
        agents::usual()
    }
}

/// A setting is changed in the page. Returns whether it is one.
pub fn change(state: &mut State, event: &UiEvent) -> bool {
    let text = event.text().unwrap_or_default().to_string();
    let on = event.checked() != Some(false);
    let mut parts = event.action.splitn(3, '|');
    let what = parts.next().unwrap_or_default();
    let ai = parts.next().unwrap_or_default();
    let account = parts.next().unwrap_or_default();
    match what {
        "model" if ai.is_empty() => state.draft_model = text,
        "extra_args" => state.draft_extra_args = text,
        "model" => {
            // An account is in the name of what it is the model of.
            let id = event.action.split_once('|').map_or("", |(_, id)| id);
            let Some((setting, _)) = state.model_of(id) else {
                return false;
            };
            // Not one of them: the choice of the agent.
            let model = setting.value(&text).unwrap_or_default();
            state.draft_models.insert(id.to_string(), model);
        }
        "own.add" => {
            let (kept, drafts) = (&state.configs, &state.draft_configs);
            let taken = |id: &str| kept.contains_key(id) || drafts.contains_key(id);
            let id = config::free("own-", taken);
            let config = Config {
                name: t!("ai.settings_new_ai").into(),
                ..Config::default()
            };
            state.draft_configs.insert(id.clone(), config);
            state.settings_of = id;
        }
        "own.drop" => {
            state.draft_configs.remove(ai);
            state.settings_of.clear();
        }
        "on" | "program" | "args" | "env" | "name" => {
            let config = state.draft_configs.entry(ai.to_string()).or_default();
            match what {
                "on" => config.off = !on,
                "program" => config.program = text,
                "args" => config.args = text,
                "env" => config.env = text,
                _ => config.name = text,
            }
        }
        "account.add" => {
            let kept = state.configs.get(ai).cloned().unwrap_or_default();
            let config = state.draft_configs.entry(ai.to_string()).or_default();
            let all = || kept.accounts.iter().chain(&config.accounts);
            let id = config::free("a", |id| all().any(|a| a.id == id));
            config.accounts.push(Profile {
                id,
                ..Profile::default()
            });
        }
        "account.drop" => {
            let config = state.draft_configs.entry(ai.to_string()).or_default();
            config.accounts.retain(|a| a.id != account);
        }
        "account.name" | "account.env" | "account.program" | "account.on" | "dir" => {
            let found = found_accounts(state, ai);
            let config = state.draft_configs.entry(ai.to_string()).or_default();
            config.change(&found, account, |profile| match what {
                "account.name" => profile.name = text,
                "account.env" => profile.env = text,
                "account.program" => profile.program = text,
                "account.on" => profile.off = !on,
                _ => profile.dir = text,
            });
        }
        _ => return false,
    }
    true
}

/// The title of a block, with its “?”.
fn caption(title: String, hint: String) -> Node {
    row([
        text(title.clone()).style(TextStyle::Caption),
        help(title, hint),
    ])
    .spacing(8.0)
}

/// The program of Claude Code, when it is found.
fn claude_program(state: &State) -> Option<String> {
    let config = state.configs.get(CLAUDE);
    let chosen = config.and_then(|c| config::path(&state.home, &c.program));
    let program = chosen.unwrap_or_else(|| {
        accounts::find_program(&state.home, &std::env::var("PATH").unwrap_or_default())
    });
    program.is_file().then(|| program.display().to_string())
}

fn is_off(state: &State, ai: &str) -> bool {
    state.draft_configs.get(ai).is_some_and(|c| c.off)
}

/// The name of an AI in the page.
fn title(state: &State, ai: &str) -> String {
    let named = state.draft_configs.get(ai).map(|c| c.name.trim());
    match named.filter(|_| agents::is_own(ai)) {
        Some("") => t!("ai.settings_new_ai").into(),
        Some(name) => visible(name),
        None => visible(ai),
    }
}

pub fn view(state: &State) -> Node {
    let claude = claude_program(state);
    let found = |ai: &str| state.installed.iter().find(|a| a.ai == ai);
    let own = state.draft_configs.keys().map(String::as_str);
    let own = own.filter(|ai| agents::is_own(ai));
    let others: Vec<&str> = KNOWN.iter().map(|k| k.name).chain(own).collect();
    let there = |ai: &str| match ai {
        CLAUDE => claude.is_some(),
        _ => found(ai).is_some(),
    };
    let ais = || std::iter::once(CLAUDE).chain(others.iter().copied());
    let installed = ais().filter(|n| there(n)).count();
    let chosen = ais().find(|n| *n == state.settings_of).unwrap_or(CLAUDE);

    let head = row([
        text(t!("ai.settings_each")).style(TextStyle::Bold),
        help(t!("ai.settings_each"), t!("ai.settings_each_help")),
        fill(),
        text(t!(
            "ai.settings_count",
            installed = installed,
            all = others.len() + 1
        ))
        .style(TextStyle::Muted),
    ])
    .spacing(8.0);
    let items = ais().map(|ai| {
        let line = item(ai, title(state, ai));
        if !there(ai) {
            line.badge(t!("ai.absent"), Tone::Quiet).dimmed()
        } else if is_off(state, ai) {
            line.badge(t!("ai.turned_off"), Tone::Quiet).dimmed()
        } else {
            line.badge(t!("ai.installed"), Tone::Good)
        }
    });
    let left = column([
        card([list("ai", items).selected(chosen)]),
        button(t!("ai.settings_add_ai"), "own.add")
            .icon("plus")
            .with_label()
            .tooltip(t!("ai.settings_add_ai_help")),
    ])
    .spacing(10.0)
    .width(260.0);
    let detail = if chosen == CLAUDE {
        claude_detail(state, claude)
    } else {
        agent_detail(state, chosen, found(chosen))
    };
    column([head, row([left, detail]).spacing(14.0).top()]).spacing(10.0)
}

/// A field under its title.
fn field(title: String, hint: String, field: Node) -> [Node; 2] {
    [caption(title, hint), field]
}

fn program_field(ai: &str, config: &Config, usual: &str) -> [Node; 2] {
    let id = format!("program|{ai}");
    field(
        t!("ai.settings_program").into(),
        t!("ai.settings_program_help").into(),
        input(id.clone(), config.program.clone(), usual).browse(format!("browse|{id}")),
    )
}

fn env_field(state: &State, ai: &str, config: &Config) -> Vec<Node> {
    let mut nodes = Vec::from(field(
        t!("ai.settings_env").into(),
        t!("ai.settings_env_help").into(),
        input(
            format!("env|{ai}"),
            config.env.clone(),
            t!("ai.settings_env_example"),
        ),
    ));
    let kept = state.configs.get(ai).map_or("", |c| c.env.as_str());
    nodes.extend(wrong_variable(kept));
    nodes
}

/// What is kept and can't be read is said.
fn wrong_variable(kept: &str) -> Option<Node> {
    let word = config::variables(kept).err()?;
    let text = t!("ai.settings_env_wrong", word = visible(&word));
    Some(notice(text, Tone::Warn))
}

/// The accounts of an AI, each with its name, where it is and whether the
/// chat offers it.
fn accounts_rows(state: &State, ai: &str, hint: String) -> Vec<Node> {
    let config = state.draft_configs.get(ai).cloned().unwrap_or_default();
    // Its variable for a folder; Claude Code has its own.
    let has_folder = ai == CLAUDE || known(ai).is_some_and(|k| !k.folder.is_empty());
    let mut rows = vec![caption(t!("ai.settings_accounts").into(), hint)];
    for profile in config.profiles(found_accounts(state, ai)) {
        let at = |what: &str| format!("{what}|{ai}|{}", profile.id);
        let usual = if profile.is_added() {
            t!("ai.settings_account_name")
        } else {
            t!("ai.settings_account_usual")
        };
        let mut cells = vec![input(at("account.name"), profile.name.clone(), usual).width(150.0)];
        if !profile.is_added() {
            // In what the others leave: a long one is on two lines.
            let dir = crate::folders::short(std::path::Path::new(&profile.dir), &state.home);
            cells.push(column([text(visible(&dir)).style(TextStyle::Muted)]));
        } else if has_folder {
            let example = if ai == CLAUDE {
                "~/.claude-client".to_string()
            } else {
                format!("~/.{}-client", ai.to_lowercase().replace(' ', "-"))
            };
            let dir = input(at("dir"), profile.dir.clone(), example);
            cells.push(dir.browse(format!("browse|{}", at("dir"))));
        } else {
            cells.push(input(
                at("account.env"),
                profile.env.clone(),
                t!("ai.settings_env_example"),
            ));
        }
        cells.push(switch(at("account.on"), !profile.off));
        if profile.is_added() {
            cells.push(
                button(t!("ai.settings_account_drop"), at("account.drop"))
                    .icon("x")
                    .tooltip(t!("ai.settings_account_drop")),
            );
        }
        rows.push(row(cells).spacing(10.0));
        // As `accounts.json` gave it.
        if !profile.program.is_empty() {
            let id = at("account.program");
            let program = input(id.clone(), profile.program.clone(), "");
            rows.push(row([
                text(t!("ai.settings_program")).style(TextStyle::Muted),
                program.browse(format!("browse|{id}")),
            ]));
        }
        let kept = state.configs.get(ai);
        let kept = kept.and_then(|c| c.accounts.iter().find(|a| a.id == profile.id));
        let Some(kept) = kept.filter(|a| a.is_added()) else {
            continue;
        };
        if has_folder && config::path(&state.home, &kept.dir).is_none() {
            rows.push(notice(t!("ai.settings_account_no_folder"), Tone::Warn));
        } else if !has_folder && kept.env.is_empty() {
            rows.push(notice(t!("ai.settings_account_no_env"), Tone::Warn));
        }
        rows.extend(wrong_variable(&kept.env));
    }
    rows.push(row([button(
        t!("ai.settings_account_add"),
        format!("account.add|{ai}"),
    )
    .icon("plus")
    .with_label()]));
    rows
}

/// Where it is, or how to have it.
fn program(name: &str, path: Option<String>) -> Vec<Node> {
    if let Some(path) = path {
        return vec![row([
            badge(t!("ai.installed"), Tone::Good),
            text(path).style(TextStyle::Mono),
        ])
        .spacing(10.0)];
    }
    let mut nodes = vec![caption(
        t!("ai.settings_install").into(),
        t!("ai.settings_install_help").into(),
    )];
    if let Some(command) = install(name) {
        nodes.push(text(command).style(TextStyle::Mono));
    }
    nodes.push(
        row([
            button(t!("ai.copy_command"), format!("copy|{name}"))
                .icon("copy")
                .with_label()
                .button_style(ButtonStyle::Accent),
            button(t!("ai.look_again"), "look")
                .icon("refresh-cw")
                .with_label(),
        ])
        .spacing(8.0),
    );
    nodes
}

fn claude_detail(state: &State, path: Option<String>) -> Node {
    let mut rows = vec![text(CLAUDE).style(TextStyle::Heading)];
    rows.extend(program(CLAUDE, path));
    let config = state.draft_configs.get(CLAUDE).cloned().unwrap_or_default();
    rows.extend(accounts_rows(
        state,
        CLAUDE,
        t!("ai.settings_accounts_help").into(),
    ));
    rows.extend(program_field(CLAUDE, &config, "claude"));
    rows.push(caption(
        t!("ai.model").into(),
        t!("ai.settings_model_help").into(),
    ));
    rows.push(input(
        "model",
        state.draft_model.clone(),
        "opus, sonnet, haiku…",
    ));
    rows.push(caption(
        t!("ai.settings_args").into(),
        t!("ai.settings_args_help").into(),
    ));
    rows.push(input(
        "extra_args",
        state.draft_extra_args.clone(),
        "--max-turns 20",
    ));
    rows.extend(env_field(state, CLAUDE, &config));
    card(rows).spacing(12.0)
}

fn agent_detail(state: &State, ai: &str, found: Option<&AcpAgent>) -> Node {
    let on = !is_off(state, ai);
    let own = agents::is_own(ai);
    let mut rows = vec![row([
        text(title(state, ai)).style(TextStyle::Heading),
        help(title(state, ai), t!("ai.settings_agent_help")),
        fill(),
        text(t!("ai.offered_in_chat")).style(TextStyle::Muted),
        switch(format!("on|{ai}"), on),
    ])
    .spacing(8.0)];
    if !on {
        return card(rows).spacing(12.0);
    }
    let config = state.draft_configs.get(ai).cloned().unwrap_or_default();
    let path = found.and_then(|a| a.command.first().cloned());
    if own {
        rows.extend(field(
            t!("ai.settings_name").into(),
            t!("ai.settings_name_help").into(),
            input(format!("name|{ai}"), config.name.clone(), ""),
        ));
    } else {
        rows.extend(program(ai, path));
    }
    // Kept, and nothing is there.
    let kept = state.configs.get(ai);
    if kept.is_some_and(|c| own || !c.program.is_empty()) && found.is_none() {
        rows.push(notice(t!("ai.settings_no_program"), Tone::Warn));
    }
    let usual = known(ai).map_or("~/bin/agent", |k| k.program);
    rows.extend(program_field(ai, &config, usual));
    rows.extend(field(
        t!("ai.settings_args").into(),
        if own {
            t!("ai.settings_own_args_help").into()
        } else {
            t!("ai.settings_agent_args_help").into()
        },
        input(
            format!("args|{ai}"),
            config.args.clone(),
            if own { "acp" } else { "" },
        ),
    ));
    rows.extend(env_field(state, ai, &config));
    let hint = match known(ai).map(|k| k.folder).filter(|f| !f.is_empty()) {
        Some(variable) => t!("ai.settings_accounts_folder_help", variable = variable),
        None => t!("ai.settings_accounts_env_help"),
    };
    rows.extend(accounts_rows(state, ai, hint.into()));
    rows.push(caption(
        t!("ai.model").into(),
        t!("ai.settings_agent_model_help").into(),
    ));
    // Each account is offered its own.
    let profiles = config.profiles(agents::usual());
    let several = profiles.len() > 1;
    let mut none = true;
    for profile in &profiles {
        let id = agents::id(ai, profile);
        let Some((setting, picked)) = state.model_of(&id) else {
            continue;
        };
        none = false;
        let picked = state.draft_models.get(&id).unwrap_or(&picked);
        let its_own = t!("ai.model_its_own").into_owned();
        let label = setting.values.iter().find(|(value, _)| value == picked);
        let label = label.map_or(its_own.clone(), |(_, label)| label.clone());
        let labels = setting.values.iter().map(|(_, label)| label.clone());
        let models = select(
            format!("model|{id}"),
            std::iter::once(its_own).chain(labels),
            Some(label),
        );
        let name = match profile.shown_name() {
            name if name.is_empty() => t!("ai.settings_account_usual").into(),
            name => visible(&name),
        };
        rows.push(if several {
            row([text(name).style(TextStyle::Muted), models]).spacing(10.0)
        } else {
            models
        });
    }
    if none {
        rows.push(text(t!("ai.models_unknown")).style(TextStyle::Muted));
    }
    rows.push(notice(
        t!("ai.agent_decides", agent = title(state, ai)),
        Tone::Quiet,
    ));
    if own {
        rows.push(row([button(
            t!("ai.settings_drop_ai"),
            format!("own.drop|{ai}"),
        )
        .button_style(ButtonStyle::Danger)
        .icon("trash-2")
        .with_label()]));
    }
    card(rows).spacing(12.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_typed_waits_and_is_kept_or_given_up() {
        let mut state = State {
            draft_model: " opus ".into(),
            draft_extra_args: "--max-turns 5".into(),
            ..State::default()
        };
        assert_eq!(state.settings_pending(), 2);
        state.settings_cancel();
        assert_eq!(state.settings_pending(), 0);
        state.draft_model = "haiku".into();
        state.data_dir = std::env::temp_dir().join("ardoise-ai-settings-test");
        let _ = std::fs::create_dir_all(&state.data_dir);
        state.settings_keep();
        assert_eq!(state.model, "haiku");
        assert_eq!(state.settings().model, "haiku");
        state.settings_reset();
        assert_eq!(state.settings_pending(), 1);
        let page = serde_json::to_string(&view(&state)).unwrap();
        assert!(page.contains("--max-turns 20"), "Claude first: {page}");
        for known in KNOWN {
            assert!(page.contains(known.name), "{page}");
        }
    }

    #[test]
    fn an_agent_is_set_in_its_own_page() {
        use crate::acp::protocol::Setting;
        use serde_json::{json, Value};
        let data = tempfile::tempdir().unwrap();
        let mut state = State {
            data_dir: data.path().into(),
            settings_of: "OpenCode".into(),
            ..State::default()
        };
        let page = |state: &State| serde_json::to_string(&view(state)).unwrap();
        let set = |state: &mut State, action: &str, value: Value| {
            let event = UiEvent {
                panel: "settings".into(),
                action: action.into(),
                value: Some(value),
            };
            assert!(change(state, &event), "{action}");
        };
        // Not there: how to have it. Its models are not known.
        assert!(page(&state).contains(install("OpenCode").unwrap()));
        assert!(page(&state).contains("copy|OpenCode"));
        assert!(!page(&state).contains("model|OpenCode"));

        state.installed = vec![AcpAgent {
            id: "OpenCode".into(),
            ai: "OpenCode".into(),
            name: "OpenCode".into(),
            command: vec!["/bin/opencode".into(), "acp".into()],
            ..AcpAgent::default()
        }];
        state.offered.insert(
            "acp:OpenCode".into(),
            vec![Setting {
                id: "model".into(),
                name: "Model".into(),
                category: "model".into(),
                current: "a".into(),
                values: ["a", "b"].map(|v| (v.into(), v.to_uppercase())).to_vec(),
                legacy: false,
            }],
        );
        assert!(page(&state).contains("/bin/opencode"));
        assert!(!page(&state).contains("copy|OpenCode"));
        set(&mut state, "model|OpenCode", json!("B"));
        set(&mut state, "program|OpenCode", json!(" /opt/opencode "));
        set(&mut state, "args|OpenCode", json!("--x"));
        assert_eq!(state.settings_pending(), 3);
        assert!(page(&state).contains("\"selected\":\"B\""));
        assert!(state.picks.is_empty(), "not before it is applied");
        state.settings_cancel();
        assert_eq!(state.settings_pending(), 0);

        set(&mut state, "model|OpenCode", json!("B"));
        set(&mut state, "program|OpenCode", json!(" /opt/opencode "));
        state.settings_keep();
        assert_eq!(state.settings_pending(), 0);
        let kept = state.settings();
        assert_eq!(kept.picks["acp:OpenCode"]["model"], "b");
        assert_eq!(kept.agents["OpenCode"].program, "/opt/opencode");

        // Turned off: nothing more to set.
        set(&mut state, "on|OpenCode", json!(false));
        assert_eq!(state.settings_pending(), 1);
        assert!(!page(&state).contains("program|OpenCode"));

        state.settings_reset();
        state.settings_keep();
        let kept = state.settings();
        assert!(kept.agents.is_empty() && kept.picks["acp:OpenCode"].is_empty());
    }

    #[test]
    fn the_model_and_the_arguments_reach_claude() {
        use crate::claude::protocol::{arguments, Mode};
        let args = arguments(Mode::default(), None, "sonnet", true, "--max-turns \"2 3\"");
        assert!(args.windows(2).any(|w| w == ["--model", "sonnet"]));
        assert!(args.windows(2).any(|w| w == ["--max-turns", "2 3"]));
        let plain = arguments(Mode::default(), None, "", true, "");
        assert!(!plain.contains(&"--model".to_string()));
    }
}
