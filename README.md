# AI — an Ardoise Editor plugin

[Claude Code](https://code.claude.com) in a panel at the right of [Ardoise Editor](https://github.com/ardoise-editor/ardoise) (2.11+). It runs your `claude` command, with your accounts, settings and usage: nothing of them is read by the plugin to log in.

## The chat

Write what Claude has to do (**Enter** sends, **Shift+Enter** starts a line); the answer is written as it comes, in Markdown, with the tools it uses. **Stop** interrupts it. Slash commands (`/cost`, `/compact`…) are sent as they are.

## The folder

Claude works in your **home folder** at first. The list also offers the projects (as they are added), the folders of the open files and the repositories they are in, and **Browse…** for any other. A conversation stays in its folder: picking another begins a new one, once confirmed. The conversations listed are those of the folder picked (**Every project** lists them all).

## Permissions

A list picks how Claude asks: **ask before acting**, accept edits, plan only, auto, don't ask (refuse), or **bypass** (`--dangerously-skip-permissions`, confirmed when picked, and said in red while on).

What Claude asks waits **in the chat**: the whole command or the file, **See the change** for an edit, **Allow**, **Deny** (with why, if you wish), and the "always" rules Claude Code offers, each saying where it is written. Its questions are answered there too, and a plan is approved or sent back. Nothing is allowed by a key.

Driven this way, Claude Code does not ask whether you trust a folder, yet applies its settings and runs its hooks: the plugin asks first, once a folder.

## Accounts

Each `~/.claude-<name>` folder (and `~/.claude`) is an account, picked in the panel: the plugin sets `CLAUDE_CONFIG_DIR`, as shell functions like `claude-perso` do. Others, or another program, go in `accounts.json` of the plugin's data folder:

```json
[{"name": "work", "dir": "/home/me/work-claude", "program": "/opt/claude/claude"}]
```

## Conversations

The list shows those of the account for the project (or every project): when, their title, the start of their id. Picking one shows what was said (the last 300 pieces) and the next message takes it up again, in its folder. It reads the files Claude Code keeps, whose form is not documented: a new version of `claude` may change it.

## Following the files

With **Follow Claude**, a file it changes is opened at the line changed. The editor marks in the margin what differs from before the conversation, and **Changed files** lists them, each to open or compare. For a command (`sed -i`, `>> .env`, a script), the files it names are read before it ends, and the folder is then looked at for those written since the step before, ignored files included (not in `node_modules`, `target` and the like, nor logs). Without Git: a `.env` is followed too. A file the command named is compared when it was read in time; another one is listed and opened without a comparison. In a huge folder (the home one) the look is cut short, so a file the command does not name may be missed; a file another program writes meanwhile may be listed. A file you have unsaved changes in is not reloaded: the editor warns you. The Git plugin, if installed, may replace the marks with its own.

## Mentions

Right click a file or a folder, or the text: **Send the File to Claude** (`@src/a.rs`) or **Send These Lines to Claude** (`@src/a.rs#L3-7`).

## Status line

The command of `statusLine` in the account's settings (else `~/.claude-statusline.sh`) is run with what Claude Code would give it — model, folder, cost, context, 5-hour and 7-day limits — and shown with its colors. The limits come from the conversation; before its first answer, from `widget-usage.json` when your script keeps it.

## Build

```sh
cargo test       # tests/drive.rs drives the plugin with a fake claude: nothing is spent
cargo build --release && mkdir -p bin && cp target/release/ai-plugin bin/
```

Then in Ardoise: **Preferences › Plugins › Link a folder…** and pick this folder.

The exchange with `claude` (`--input-format stream-json --permission-prompt-tool stdio`) is what the Agent SDK uses; it is not documented by the command line and was checked with Claude Code 2.1.332.

## License

MIT
