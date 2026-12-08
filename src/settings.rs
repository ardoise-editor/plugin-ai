//! Preferences › Plugins › AI: the assistants in a list, and for the one
//! chosen what can be set.

use ardoise_plugin::protocol::UiEvent;
use ardoise_plugin::ui::*;
use rust_i18n::t;

use crate::acp::agents::{AcpAgent, Known, KNOWN};
use crate::agent::Agent;
use crate::state::State;
use crate::ui::visible;

const CLAUDE: &str = "Claude";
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
    matches!(action, "model" | "extra_args")
        || action.starts_with("program|")
        || action.starts_with("args|")
}

/// A setting is changed in the page. Returns whether it is one.
pub fn change(state: &mut State, event: &UiEvent) -> bool {
    let text = event.text().unwrap_or_default().to_string();
    let (what, agent) = event.action.split_once('|').unwrap_or((&event.action, ""));
    match what {
        "model" if agent.is_empty() => state.draft_model = text,
        "extra_args" => state.draft_extra_args = text,
        "model" => {
            let Some((setting, _)) = state.model_of(agent) else {
                return false;
            };
            // Not one of them: the choice of the agent.
            let model = setting.value(&text).unwrap_or_default();
            state.draft_models.insert(agent.to_string(), model);
        }
        "on" | "program" | "args" => {
            let config = state.draft_configs.entry(agent.to_string()).or_default();
            match what {
                "on" => config.off = event.checked() == Some(false),
                "program" => config.program = text,
                _ => config.args = text,
            }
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
    let mut accounts = state.agents.iter().filter_map(|a| match a {
        Agent::Claude(account) => Some(account.program()),
        Agent::Acp(_) => None,
    });
    let program = accounts.find(|p| p.is_file())?;
    Some(program.display().to_string())
}

fn is_off(state: &State, name: &str) -> bool {
    state.draft_configs.get(name).is_some_and(|c| c.off)
}

pub fn view(state: &State) -> Node {
    let claude = claude_program(state);
    let found = |name: &str| state.installed.iter().find(|a| a.name == name);
    let own = state.installed.iter().map(|a| a.name.as_str());
    let own = own.filter(|name| known(name).is_none());
    let others: Vec<&str> = KNOWN.iter().map(|k| k.name).chain(own).collect();
    let there = |name: &str| match name {
        CLAUDE => claude.is_some(),
        _ => found(name).is_some(),
    };
    let names = || std::iter::once(CLAUDE).chain(others.iter().copied());
    let installed = names().filter(|n| there(n)).count();
    let chosen = names().find(|n| *n == state.settings_of).unwrap_or(CLAUDE);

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
    let items = names().map(|name| {
        let line = item(name, visible(name));
        if !there(name) {
            line.badge(t!("ai.absent"), Tone::Quiet).dimmed()
        } else if is_off(state, name) {
            line.badge(t!("ai.turned_off"), Tone::Quiet).dimmed()
        } else {
            line.badge(t!("ai.installed"), Tone::Good)
        }
    });
    let left = column([card([list("ai", items).selected(chosen)])]).width(260.0);
    let detail = if chosen == CLAUDE {
        claude_detail(state, claude)
    } else {
        agent_detail(state, chosen, found(chosen))
    };
    column([head, row([left, detail]).spacing(14.0).top()]).spacing(10.0)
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
    rows.push(caption(
        t!("ai.settings_accounts").into(),
        t!("ai.settings_accounts_help").into(),
    ));
    for agent in &state.agents {
        if let Agent::Claude(account) = agent {
            rows.push(
                row([
                    text(agent.label()),
                    text(account.dir.display().to_string()).style(TextStyle::Muted),
                ])
                .spacing(10.0),
            );
        }
    }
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
    card(rows).spacing(12.0)
}

fn agent_detail(state: &State, name: &str, found: Option<&AcpAgent>) -> Node {
    let on = !is_off(state, name);
    let mut rows = vec![row([
        text(visible(name)).style(TextStyle::Heading),
        help(visible(name), t!("ai.settings_agent_help")),
        fill(),
        text(t!("ai.offered_in_chat")).style(TextStyle::Muted),
        switch(format!("on|{name}"), on),
    ])
    .spacing(8.0)];
    if !on {
        return card(rows).spacing(12.0);
    }
    if let Some(agent) = found.filter(|a| a.own) {
        rows.push(text(visible(&agent.command.join(" "))).style(TextStyle::Mono));
        rows.push(notice(t!("ai.settings_own"), Tone::Quiet));
    } else {
        let config = state.draft_configs.get(name).cloned().unwrap_or_default();
        rows.extend(program(name, found.map(|a| a.command[0].clone())));
        // Kept, and nothing is there.
        let kept = state
            .configs
            .get(name)
            .is_some_and(|c| !c.program.is_empty());
        if kept && found.is_none() {
            rows.push(notice(t!("ai.settings_no_program"), Tone::Warn));
        }
        rows.push(caption(
            t!("ai.settings_program").into(),
            t!("ai.settings_program_help").into(),
        ));
        let usual = known(name).map_or("", |k| k.program);
        rows.push(
            input(format!("program|{name}"), config.program, usual)
                .browse(format!("browse|{name}")),
        );
        rows.push(caption(
            t!("ai.settings_args").into(),
            t!("ai.settings_agent_args_help").into(),
        ));
        rows.push(input(format!("args|{name}"), config.args, ""));
    }
    rows.push(caption(
        t!("ai.model").into(),
        t!("ai.settings_agent_model_help").into(),
    ));
    rows.push(match state.model_of(name) {
        Some((setting, picked)) => {
            let picked = state.draft_models.get(name).unwrap_or(&picked);
            let own = t!("ai.model_its_own").into_owned();
            let label = setting.values.iter().find(|(value, _)| value == picked);
            let label = label.map_or(own.clone(), |(_, label)| label.clone());
            let labels = setting.values.iter().map(|(_, label)| label.clone());
            select(
                format!("model|{name}"),
                std::iter::once(own).chain(labels),
                Some(label),
            )
        }
        None => text(t!("ai.models_unknown")).style(TextStyle::Muted),
    });
    rows.push(notice(
        t!("ai.agent_decides", agent = visible(name)),
        Tone::Quiet,
    ));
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
            name: "OpenCode".into(),
            command: vec!["/bin/opencode".into(), "acp".into()],
            env: Default::default(),
            own: false,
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
