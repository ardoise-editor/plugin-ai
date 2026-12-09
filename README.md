# AI — an Ardoise Editor plugin

[Claude Code](https://code.claude.com) in a panel at the right of [Ardoise Editor](https://github.com/ardoise-editor/ardoise) (2.22+). It runs your `claude` command, with your accounts, settings and usage: nothing of them is read by the plugin to log in. Other agents, with other models, can take its place: see [Other agents](#other-agents).

## The chat

Write what Claude has to do (**Enter** sends, **Shift+Enter** starts a line); the answer is written as it comes, in Markdown, with the tools it uses. **Stop** interrupts it.

- **The model** is picked beside the account, among those `claude` offers: at once in this conversation, and for the next ones.
- **While it works**, what you send waits and is sent when it is done. It can be taken back in the field or removed. **Stop**, or a turn that fails, puts it all back in the field.
- **Pictures**: paste a screenshot (**Ctrl+V**), drop files on the field from a file manager or from the projects, or use **+** (PNG, JPEG, GIF, WebP; 20 MB at most). Another file is named (`@src/a.rs`). A picture pasted is kept for a day in the plugin's data folder.
- **`/`** at the beginning lists the commands of Claude Code, **`@`** the files of the folder (those Git does not ignore): arrows, then Enter or Tab.
- **Tasks**: the list Claude keeps is shown above the field, with how far it is.
- **Thinking** is folded on one line, and what a command printed opens with its `>_` button.
- **The field** grows with its text; drag its top edge to choose its height (a double click there goes back).

To know the models and the commands before the first message, `claude` is started for a moment in the folders you trust. Nothing is said to it and nothing is spent.

## The folder

Claude works in your **home folder** at first. The list also offers the projects (as they are added), the folders of the open files and the repositories they are in, and **Browse…** for any other. A conversation stays in its folder: picking another begins a new one, once confirmed. The conversations listed are those of the folder picked (the **All** tab of their list shows those of every folder).

## Permissions

A list picks how Claude asks: **ask before acting**, accept edits, plan only, auto, don't ask (refuse), or **bypass** (`--dangerously-skip-permissions`, confirmed when picked, and said in red while on). A dot says how far the mode goes: green asks, blue only reads, amber edits, red does all.

What Claude asks waits **in the chat**: the whole command or the file, **See the change** for an edit, **Allow**, **Deny** (with why, if you wish), and the "always" rules Claude Code offers, each saying where it is written. Its questions are answered there too, and a plan is approved or sent back. Nothing is allowed by a key.

Driven this way, Claude Code does not ask whether you trust a folder, yet applies its settings and runs its hooks: the plugin asks first, once a folder.

## Accounts

Each `~/.claude-<name>` folder (and `~/.claude`) is an account, picked in the panel: the plugin sets `CLAUDE_CONFIG_DIR`, as shell functions like `claude-perso` do.

**Preferences › Plugins › AI** lists them: each can have another name or be hidden from the chat, and **Add an account** takes a folder that is elsewhere. One that does not exist yet is made when you log in. (The `accounts.json` of earlier versions is taken in, then renamed `accounts.json.old`.)

## Other agents

The list of accounts also offers the agents that speak the [Agent Client Protocol](https://agentclientprotocol.com) (version 1) whose program is installed:

OpenCode (`opencode`), Codex (`codex-acp`), Gemini (`gemini`), GitHub Copilot (`copilot`), Mistral Vibe (`vibe-acp`), Cursor (`cursor-agent`), Qwen Code (`qwen`), Kimi Code (`kimi`), Grok (`grok`) and goose (`goose`).

**Preferences › Plugins › AI** lists them with Claude Code. For each: whether it is installed (else the command that installs it, to copy), whether the chat offers it, its program, more arguments, environment variables, its accounts and the model of their new conversations. **Add an AI** takes any other program that speaks the protocol.

- **Accounts**: the usual one is that of its command in a terminal. Another has a folder of its own, given by the variable of the AI: `CODEX_HOME`, `GEMINI_CLI_HOME`, `COPILOT_HOME`, `VIBE_HOME`, `QWEN_HOME`, `KIMI_CODE_HOME`, `GROK_HOME`, and `XDG_DATA_HOME` for OpenCode (what it runs sees it too). Cursor, goose and the AIs you add have none that moves their login: their accounts are told by variables you type, such as a key, kept as typed in the plugin's `settings.json`.
- **Models**: those the agent offers are listed in the panel once a conversation is open (**Show its models** opens one). The one picked is kept for the next conversations; the mode is not.
- **Login**: each agent keeps its own. When it asks for it, the chat offers its ways to log in; some only work with its command in a terminal.
- **Permissions**: what the agent asks waits in the chat, with the answers it offers. **It decides what it asks**: the protocol doesn't oblige it to. OpenCode asks nothing by default, so the plugin sets `OPENCODE_CONFIG_CONTENT` for it to ask before edits and commands, unless you set that variable; an AI you add is started as you write it. A refusal can't say why.
- **Stop** asks the agent to stop; pressed again, it ends it. The next message takes the conversation up again.
- **Conversations** are listed and read back when the agent can.
- **Pictures, commands, plan and thinking** are those the agent gives. One that does not see pictures is told where the file is.
- The status line, the limits and the questions with choices are for Claude Code only.

## Conversations

The title of the conversation opens the list of those of the account, in **this folder** or **all** of them: their title, when, the start of their id. Picking one shows what was said (the last 300 pieces) and the next message takes it up again, in its folder. It reads the files Claude Code keeps, whose form is not documented: a new version of `claude` may change it.

## Following the files

With **Follow** lit, a file it changes is opened at the line changed. The editor marks in the margin what differs from before the conversation, and **Changed files** lists them, each to open or compare. For a command (`sed -i`, `>> .env`, a script), the files it names are read before it ends, and the folder is then looked at for those written since the step before, ignored files included (not in `node_modules`, `target` and the like, nor logs). Without Git: a `.env` is followed too. A file the command named is compared when it was read in time; another one is listed and opened without a comparison. In a huge folder (the home one) the look is cut short, so a file the command does not name may be missed; a file another program writes meanwhile may be listed. A file you have unsaved changes in is not reloaded: the editor warns you. The Git plugin, if installed, may replace the marks with its own.

## Mentions

Right click a file or a folder, or the text: **Send the File to Claude** (`@src/a.rs`) or **Send These Lines to Claude** (`@src/a.rs#L3-7`).

## Status line

The command of `statusLine` in the account's settings (else `~/.claude-statusline.sh`) is run with what Claude Code would give it — model, folder, cost, context, 5-hour and 7-day limits — and shown with its colors. The limits come from the conversation; before its first answer, from `widget-usage.json` when your script keeps it.

## Build

```sh
cargo test       # tests/drive.rs drives the plugin with a fake claude and a fake agent: nothing is spent
cargo build --release && mkdir -p bin && cp target/release/ai-plugin bin/
```

Then in Ardoise: **Preferences › Plugins › Link a folder…** and pick this folder.

The exchange with `claude` (`--input-format stream-json --permission-prompt-tool stdio`) is what the Agent SDK uses; it is not documented by the command line and was checked with Claude Code 2.1.339. Whole conversations were checked with OpenCode 2.4.6, its permissions with 1.19.6 too; the other agents were only started, up to their login.

## License

MIT
