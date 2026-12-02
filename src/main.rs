//! The AI plugin of Ardoise: Claude Code in a panel at the right. The chat,
//! its permissions answered there, the accounts and the conversations, the
//! status line, and the files it changes followed in the editor.

mod app;
mod changes;
mod chat;
mod claude;
mod folders;
mod mention;
mod settings;
mod snapshot;
mod state;
mod statusline;
mod ui;

use std::path::{Path, PathBuf};

use ardoise_plugin::protocol::{Context, InitializeParams, Settings, UiEvent};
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
            let read = |name: &str| std::fs::read_to_string(params.data_dir.join(name)).ok();
            state.accounts = accounts::detect(&state.home, read("accounts.json").as_deref());
            state.limits = read("limits.json")
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            let settings = read("settings.json")
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            state.load(settings);
        }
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
        if panel == SETTINGS {
            let ctx = self.ctx(host);
            host.render(SETTINGS, settings::view(&ctx.lock()));
            return;
        }
        if panel != PANEL {
            return;
        }
        let ctx = self.ctx(host);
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
            let ctx = self.ctx(host);
            let text = event.text().unwrap_or_default().to_string();
            let mut state = ctx.lock();
            match event.action.as_str() {
                "model" => state.draft_model = text,
                "extra_args" => state.draft_extra_args = text,
                _ => return,
            }
            if state.settings_wait {
                host.settings_pending(SETTINGS, state.settings_pending());
            } else {
                state.settings_keep();
            }
        }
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
            self.ctx(host).lock().settings_keep();
            host.settings_pending(SETTINGS, 0);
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
    }
}

fn main() -> std::io::Result<()> {
    run(Ai::default())
}
