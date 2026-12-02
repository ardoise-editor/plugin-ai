//! Preferences › Plugins › AI: the model and the arguments of `claude`.

use ardoise_plugin::ui::*;
use rust_i18n::t;

use crate::state::State;

pub fn view(state: &State) -> Node {
    let field = |title: String, hint: String| {
        row([
            text(title.clone()).style(TextStyle::Bold),
            help(title, hint),
        ])
        .spacing(8.0)
    };
    card([
        field(
            t!("ai.settings_model").to_string(),
            t!("ai.settings_model_help").to_string(),
        ),
        input("model", state.draft_model.clone(), "opus, sonnet, haiku…"),
        field(
            t!("ai.settings_args").to_string(),
            t!("ai.settings_args_help").to_string(),
        ),
        input(
            "extra_args",
            state.draft_extra_args.clone(),
            "--max-turns 20",
        ),
    ])
    .spacing(10.0)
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
        assert_eq!(page.matches("\"type\":\"help\"").count(), 2);
    }

    #[test]
    fn the_model_and_the_arguments_reach_claude() {
        use crate::claude::protocol::{arguments, Mode};
        let args = arguments(Mode::default(), None, "sonnet", "--max-turns \"2 3\"");
        assert!(args.windows(2).any(|w| w == ["--model", "sonnet"]));
        assert!(args.windows(2).any(|w| w == ["--max-turns", "2 3"]));
        let plain = arguments(Mode::default(), None, "", "");
        assert!(!plain.contains(&"--model".to_string()));
    }
}
