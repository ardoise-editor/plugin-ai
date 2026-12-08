//! The AI plugin of Ardoise: Claude Code, or another agent, in a panel at the
//! right. The chat, its permissions answered there, the accounts and the
//! conversations, the status line, and the files it changes followed in the
//! editor.

mod acp;
mod agent;
mod app;
mod changes;
mod chat;
mod claude;
mod complete;
mod config;
mod folders;
mod mention;
mod pictures;
mod process;
mod settings;
mod snapshot;
mod state;
mod statusline;
mod ui;

use std::path::{Path, PathBuf};

use ardoise_plugin::protocol::{
    CompletionParams, Completions, Context, InitializeParams, Settings, UiEvent,
};
use ardoise_plugin::{run, Host, Plugin};
use rust_i18n::t;

use app::{Ctx, PANEL};

const SETTINGS: &str = "settings";
use claude::accounts;

rust_i18n::i18n!("locales", fallback = "en");

#[derive(Default)]
struct Ai {
    ctx: Option<Ctx>,
}

impl Ai {
    fn ctx(&mut self, host: &Host) -> Ctx {
        self.ctx
            .get_or_insert_with(|| Ctx::new(host.clone()))
            .clone()
    }

    /// Puts a file, or lines of it, in the field.
    fn quote(&mut self, host: &Host, path: &Path, lines: Option<(usize, usize)>) {
        let ctx = self.ctx(host);
        {
            let mut state = ctx.lock();
            // Named from the folder the conversation is held in.
            let mention = mention::mention(path, state.folder(), lines);
            state.draft = mention::added(&state.draft, &mention);
        }
        host.show_panel(PANEL);
        ctx.draw();
    }

    /// Something is done in the settings page.
    fn settings_event(&mut self, host: &Host, event: &UiEvent) {
        let ctx = self.ctx(host);
        let action = event.action.as_str();
        if let Some(agent) = action.strip_prefix("copy|") {
            if let Some(command) = settings::install(agent) {
                host.copy(command);
                host.notify(t!("ai.copied"));
            }
            return;
        }
        if let Some(field) = action.strip_prefix("browse|") {
            let picked = if field.starts_with("dir|") {
                host.pick_folder(t!("ai.settings_account_folder"))
            } else {
                host.pick_file(t!("ai.settings_program"), &[])
            };
            let Ok(Some(path)) = picked else {
                return;
            };
            let typed = UiEvent {
                panel: event.panel.clone(),
                action: field.to_string(),
                value: Some(path.display().to_string().into()),
            };
            settings::change(&mut ctx.lock(), &typed);
        } else if matches!(action, "ai" | "look") {
            // One may have been installed since.
            ctx.find_agents();
            if let (true, Some(name)) = (action == "ai", event.text()) {
                ctx.lock().settings_of = name.to_string();
            }
            host.render(SETTINGS, settings::view(&ctx.lock()));
            return;
        } else if !settings::change(&mut ctx.lock(), event) {
            return;
        }
        let wait = ctx.lock().settings_wait;
        if wait {
            host.settings_pending(SETTINGS, ctx.lock().settings_pending());
        } else {
            ctx.keep_settings();
        }
        // A field is not drawn again at each key typed.
        if !settings::is_field(action) {
            host.render(SETTINGS, settings::view(&ctx.lock()));
        }
    }
}

impl Plugin for Ai {
    fn initialize(&mut self, host: &Host, params: &InitializeParams) {
        rust_i18n::set_locale(&params.settings.locale);
        let ctx = self.ctx(host);
        {
            let mut state = ctx.lock();
            state.data_dir = params.data_dir.clone();
            state.workspace = params.workspace.clone();
            state.home = accounts::home();
            state.draws_pictures = draws_pictures(&params.app_version);
        }
        let read = |name: &str| std::fs::read_to_string(params.data_dir.join(name)).ok();
        let mut settings: state::Settings = read("settings.json")
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        // Where the accounts were added before the settings page did it.
        let older = read("accounts.json");
        if let Some(older) = &older {
            let claude = settings.agents.entry(config::CLAUDE.into()).or_default();
            if claude.accounts.is_empty() {
                claude.accounts = accounts::older(&accounts::home(), older);
            }
        }
        // Which are turned off, and where they are, is known first.
        ctx.lock().configs = settings.agents.clone();
        ctx.find_agents();
        {
            let mut state = ctx.lock();
            state.offered = read("offered.json")
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            state.limits = read("limits.json")
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            state.models = read("models.json")
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            state.load(settings);
            if older.is_some() {
                state.save();
                let file = params.data_dir.join("accounts.json");
                let _ = std::fs::rename(&file, file.with_extension("json.old"));
            }
        }
        pictures::clean(&params.data_dir);
        ctx.tick();
    }

    fn command(&mut self, host: &Host, command: &str, context: &Context) {
        let ctx = self.ctx(host);
        if !context.workspace.is_empty() {
            ctx.lock().workspace = context.workspace.clone();
        }
        match command {
            "ai.show" => host.show_panel(PANEL),
            "ai.new" => {
                host.show_panel(PANEL);
                ctx.new_conversation();
            }
            "ai.stop" => ctx.stop(),
            "ai.send_file" => match &context.file {
                Some(path) => self.quote(host, path, None),
                None => host.error(t!("ai.no_file")),
            },
            // The lines selected, or that of the cursor (or of the gutter).
            "ai.send_lines" => match host.active_file() {
                Ok(active) => match active.path {
                    Some(path) => self.quote(host, &path, active.lines),
                    None => host.error(t!("ai.no_file")),
                },
                Err(e) => host.error(e.message),
            },
            _ => {}
        }
    }

    fn panel_opened(&mut self, host: &Host, panel: &str) {
        let ctx = self.ctx(host);
        // One may have been installed since.
        ctx.find_agents();
        if panel == SETTINGS {
            host.render(SETTINGS, settings::view(&ctx.lock()));
            return;
        }
        if panel != PANEL {
            return;
        }
        ctx.lock().shown = true;
        ctx.draw();
        ctx.reload_sessions();
        ctx.refresh_status();
    }

    fn panel_closed(&mut self, host: &Host, panel: &str) {
        if panel == PANEL {
            // The conversation goes on: it is there when opened again.
            self.ctx(host).lock().shown = false;
        }
    }

    fn ui_event(&mut self, host: &Host, event: &UiEvent) {
        if event.panel == PANEL {
            self.ctx(host).ui_event(event);
        } else if event.panel == SETTINGS {
            self.settings_event(host, event);
        }
    }

    fn completion(
        &mut self,
        host: &Host,
        params: &CompletionParams,
    ) -> Result<Completions, String> {
        if params.panel != PANEL {
            return Ok(Completions::default());
        }
        Ok(self.ctx(host).complete(&params.text, params.offset))
    }

    fn settings_mode(&mut self, host: &Host, draft: bool) {
        let ctx = self.ctx(host);
        let mut state = ctx.lock();
        state.settings_wait = draft;
        if draft {
            host.settings_pending(SETTINGS, state.settings_pending());
        }
    }

    fn settings_apply(&mut self, host: &Host, panel: &str) {
        if panel == SETTINGS {
            let ctx = self.ctx(host);
            ctx.keep_settings();
            host.settings_pending(SETTINGS, 0);
            host.render(SETTINGS, settings::view(&ctx.lock()));
        }
    }

    fn settings_cancel(&mut self, host: &Host, panel: &str) {
        if panel == SETTINGS {
            let ctx = self.ctx(host);
            ctx.lock().settings_cancel();
            host.settings_pending(SETTINGS, 0);
            host.render(SETTINGS, settings::view(&ctx.lock()));
        }
    }

    fn settings_reset(&mut self, host: &Host, panel: &str) {
        if panel == SETTINGS {
            let ctx = self.ctx(host);
            let mut state = ctx.lock();
            state.settings_reset();
            host.settings_pending(SETTINGS, state.settings_pending());
            host.render(SETTINGS, settings::view(&state));
        }
    }

    fn file_opened(&mut self, host: &Host, path: &Path) {
        let ctx = self.ctx(host);
        let new = ctx.lock().open_files.insert(path.to_path_buf());
        if new {
            ctx.draw();
        }
    }

    fn file_closed(&mut self, host: &Host, path: &Path) {
        let ctx = self.ctx(host);
        let was = ctx.lock().open_files.remove(path);
        if was {
            ctx.draw();
        }
    }

    fn workspace_changed(&mut self, host: &Host, folders: &[PathBuf]) {
        let ctx = self.ctx(host);
        ctx.lock().workspace = folders.to_vec();
        ctx.draw();
    }

    /// The file in front is among the open ones: its folder is offered, the
    /// one picked stays.
    fn active_file_changed(&mut self, host: &Host, path: Option<&Path>) {
        if let Some(path) = path {
            self.file_opened(host, path);
        }
    }

    fn settings_changed(&mut self, host: &Host, settings: &Settings) {
        rust_i18n::set_locale(&settings.locale);
        let ctx = self.ctx(host);
        ctx.draw();
        host.render(SETTINGS, settings::view(&ctx.lock()));
    }

    fn shutdown(&mut self, host: &Host) {
        let ctx = self.ctx(host);
        let running = ctx.lock().running.take();
        drop(running);
        ctx.end_acp();
    }
}

fn draws_pictures(editor: &str) -> bool {
    let mut parts = editor.split('.').map(|n| n.parse::<u32>().unwrap_or(0));
    (parts.next(), parts.next()) >= (Some(2), Some(22))
}

fn main() -> std::io::Result<()> {
    run(Ai::default())
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_older_editor_is_given_no_picture() {
        for (version, draws) in [("2.21.1", false), ("2.22.0", true), ("3.0.0", true)] {
            assert_eq!(super::draws_pictures(version), draws, "{version}");
        }
    }
}
