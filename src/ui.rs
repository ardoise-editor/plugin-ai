//! The panel: the account and the mode, the conversations, the chat, what
//! waits for an answer, the field and the status line. Made from the state
//! only.

use ardoise_plugin::ui::*;
use rust_i18n::t;
use serde_json::Value;

use crate::acp::protocol::Login;
use crate::agent::{Agent, Choice, Kind, Request, Session, ToolUse};
use crate::changes;
use crate::chat::{summary, Answers, Entry, ToolState};
use crate::claude::protocol::Mode;
use crate::folders;
use crate::state::State;

/// The pieces of the conversation drawn, the last ones.
const SHOWN: usize = 150;
/// The most of a command or of an input shown in a permission.
const MOST_ASKED: usize = 20_000;

fn muted(value: impl Into<String>) -> Node {
    text(value).style(TextStyle::Muted)
}

fn mono(value: impl Into<String>) -> Node {
    text(value).style(TextStyle::Mono)
}

fn heading(value: impl Into<String>) -> Node {
    text(value).style(TextStyle::Bold)
}

fn picto(key: &str, action: &str, icon: &str) -> Node {
    button(t!(key), action)
        .button_style(ButtonStyle::Ghost)
        .icon(icon)
}

/// The room of the panel, in pixels: the status line says how many of its
/// columns it has (a panel at the right, until it is known).
fn room(state: &State) -> f32 {
    match state.status_cols {
        0 => 350.0,
        cols => f32::from(cols) * 7.8 + 20.0,
    }
}

/// About the width of a text of the interface.
fn text_width(text: &str) -> f32 {
    let wide = |c: char| match c {
        'i' | 'j' | 'l' | 't' | 'f' | 'r' | ' ' | '.' | ',' | ':' | '\'' | '|' | '/' => 4.2,
        'm' | 'w' | '%' | '@' => 11.0,
        c if c.is_uppercase() => 9.0,
        c if c.is_ascii() || c.is_alphabetic() && (c as u32) < 0x2e80 => 7.0,
        _ => 13.0,
    };
    text.chars().map(wide).sum()
}

/// On one line, no wider than `room`.
fn one_line(text: &str, room: f32) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut line = visible(&line);
    if text_width(&line) <= room {
        return line;
    }
    while !line.is_empty() && text_width(&line) + 10.0 > room {
        line.pop();
    }
    format!("{}…", line.trim_end())
}

/// About the width of a list, as wide as its longest option.
fn select_width(options: &[String]) -> f32 {
    let longest = options.iter().map(|o| text_width(o)).fold(0.0, f32::max);
    longest + 50.0
}

/// Nodes side by side, on as many rows as the room asks for: the editor does
/// not wrap a row. `end` goes to the right of the first.
fn flow(room: f32, nodes: Vec<(f32, Node)>, end: Option<(f32, Node)>) -> Node {
    const BETWEEN: f32 = 6.0;
    let mut rows: Vec<Vec<Node>> = vec![Vec::new()];
    let kept = end.as_ref().map_or(0.0, |(width, _)| width + BETWEEN);
    let mut left = room - kept;
    for (width, node) in nodes {
        if width > left && rows.last().is_some_and(|r| !r.is_empty()) {
            rows.push(Vec::new());
            left = room;
        }
        left -= width + BETWEEN;
        if let Some(row) = rows.last_mut() {
            row.push(node);
        }
    }
    if let Some((_, node)) = end {
        rows[0].extend([fill(), node]);
    }
    column(rows.into_iter().map(|r| row(r).spacing(BETWEEN))).spacing(BETWEEN)
}

/// How far an agent goes without asking: the color of a dot by its mode.
const ASKS: &str = "#4ec977";
const READS: &str = "#5aa7ff";
const EDITS: &str = "#f0b429";
const ALL: &str = "#f2555a";
const UNKNOWN: &str = "#8a8f9c";

fn mode_color(mode: Mode) -> &'static str {
    match mode {
        // What is not allowed already is refused.
        Mode::Ask | Mode::DontAsk => ASKS,
        Mode::Plan => READS,
        Mode::AcceptEdits | Mode::Auto => EDITS,
        Mode::Bypass => ALL,
    }
}

/// A mode of another agent: what it lets through is known by its name only.
fn agent_mode_color(value: &str) -> &'static str {
    let value = value.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| value.contains(w));
    if has(&["yolo", "bypass", "full", "danger"]) {
        ALL
    } else if has(&["edit", "auto"]) {
        EDITS
    } else if has(&["plan", "read"]) {
        READS
    } else if has(&["ask", "default"]) {
        ASKS
    } else {
        UNKNOWN
    }
}

fn dot(color: &str) -> Node {
    let svg = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 8 8'><circle cx='4' cy='4' r='4' fill='{color}'/></svg>"
    );
    let image = Node::Image {
        svg,
        height: Some(8.0),
    };
    column([image]).width(8.0)
}

/// A text as it is, so that nothing in it hides: control characters and
/// those that turn the reading order are written out.
pub fn visible(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '\n' | '\t' => out.push(c),
            c if c.is_control()
                || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}') =>
            {
                out.push_str(&format!("\\u{{{:x}}}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// The date and time here, `26/11 17:05`.
pub fn local_time(seconds: i64) -> String {
    let mut parts: libc::tm = unsafe { std::mem::zeroed() };
    let time = seconds as libc::time_t;
    // SAFETY: both point to values of the right types.
    if unsafe { libc::localtime_r(&time, &mut parts) }.is_null() {
        return String::new();
    }
    format!(
        "{:02}/{:02} {:02}:{:02}",
        parts.tm_mday,
        parts.tm_mon + 1,
        parts.tm_hour,
        parts.tm_min
    )
}

fn cut(text: &str, most: usize) -> String {
    if text.chars().count() > most {
        format!("{}…", text.chars().take(most).collect::<String>())
    } else {
        text.to_string()
    }
}

/// What a conversation says under its title: when, where (when those of
/// every folder are listed) and which.
fn session_note(session: &Session, folders: bool) -> String {
    let seconds = session
        .modified
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let id: String = session.id.chars().take(8).collect();
    let folder = session
        .folder
        .file_name()
        .filter(|_| folders)
        .map(|f| format!("{} · ", f.to_string_lossy()))
        .unwrap_or_default();
    format!("{} · {folder}{id}", local_time(seconds))
}

/// The title of the conversation shown.
fn title(state: &State) -> String {
    let id = state.chat.session.as_deref();
    let listed = state.sessions.iter().find(|s| Some(s.id.as_str()) == id);
    // Begun just now, not listed yet: what was asked first.
    let asked = state.chat.entries.iter().find_map(|e| match e {
        Entry::User(said) => Some(said),
        _ => None,
    });
    match listed.map(|s| &s.title).or(asked) {
        Some(title) if !title.trim().is_empty() => title.clone(),
        _ => t!("ai.new_conversation").into_owned(),
    }
}

/// Where the conversation is held, and which one it is; then the others,
/// when they are asked for.
fn conversation_bar(state: &State) -> [Node; 2] {
    let room = room(state);
    let here = state.folder();
    let place = here.map_or_else(String::new, |f| folders::brief(f, &state.home));
    let place = one_line(&place, 170.0);
    let mut menu: Vec<MenuItem> = state
        .folders()
        .into_iter()
        .map(|(name, folder)| {
            let on = Some(folder.as_path()) == here;
            MenuItem::new(name, format!("folder|{}", folder.display())).icon(if on {
                "check"
            } else {
                "folder"
            })
        })
        .collect();
    menu.push(MenuItem::separator());
    menu.push(MenuItem::new(t!("ai.folder_browse"), "browse"));
    // What is left of the row, beside the folder and the pictos.
    let left = (room - text_width(&place) - 148.0).clamp(80.0, 600.0);
    let arrow = if state.sessions_open { "▴" } else { "▾" };
    let name = one_line(&title(state), left);
    let bar = row([
        button(place, "")
            .icon("folder")
            .with_label()
            .tooltip(here.map_or_else(String::new, |f| f.display().to_string()))
            .dropdown(menu),
        muted("›"),
        button(format!("{name} {arrow}"), "sessions")
            .button_style(ButtonStyle::Ghost)
            .tooltip(t!("ai.conversations"))
            .active(state.sessions_open),
        fill(),
        picto("ai.new_conversation", "new", "plus"),
        picto("ai.reload", "reload", "refresh-cw"),
    ])
    .spacing(4.0);
    if !state.sessions_open {
        return [bar, space(0.0)];
    }
    let every = state.every_folder;
    let rows = state
        .sessions
        .iter()
        .map(|s| item(s.id.clone(), one_line(&s.title, room - 50.0)).note(session_note(s, every)));
    let found = if state.sessions.is_empty() {
        muted(t!("ai.no_conversation"))
    } else {
        let list = list("session", rows);
        let list = match &state.chat.session {
            Some(id) => list.selected(id.clone()),
            None => list,
        };
        scroll(list).height((state.sessions.len() as f32 * 42.0).min(210.0))
    };
    let tabs = tabs(
        "every",
        [
            item("here", t!("ai.this_folder")),
            item("all", t!("ai.every_folder")),
        ],
    )
    .selected(if every { "all" } else { "here" });
    [bar, card([column([tabs]).width(240.0), found]).spacing(6.0)]
}

fn tool_line(tool: &ToolUse, state: &ToolState, side: bool) -> Node {
    let mark = match state {
        ToolState::Running => "…",
        ToolState::Done => "✓",
        ToolState::Failed(_) => "✗",
    };
    let indent = if side { "↳ " } else { "" };
    let line = muted(format!(
        "{indent}{mark} {}  {}",
        tool.name,
        visible(&summary(tool))
    ));
    match state {
        ToolState::Failed(why) if !why.is_empty() => {
            column([line, text(cut(&visible(why), 300)).style(TextStyle::Error)]).spacing(2.0)
        }
        _ => line,
    }
}

/// What a permission would not ask again, in words.
pub fn rule_label(rule: &Value) -> String {
    let place = match rule["destination"].as_str().unwrap_or_default() {
        "session" => t!("ai.for_session"),
        "localSettings" => t!("ai.in_local_settings"),
        "projectSettings" => t!("ai.in_project_settings"),
        "userSettings" => t!("ai.in_user_settings"),
        _ => "".into(),
    };
    let list = |key: &str, one: &dyn Fn(&Value) -> String| {
        rule[key]
            .as_array()
            .map(|a| a.iter().map(one).collect::<Vec<_>>().join(", "))
            .unwrap_or_default()
    };
    let what = match rule["type"].as_str().unwrap_or_default() {
        "setMode" => Mode::from_name(rule["mode"].as_str().unwrap_or_default()).map_or_else(
            || rule["mode"].as_str().unwrap_or_default().to_string(),
            |m| t!(m.key()).into_owned(),
        ),
        "addDirectories" => t!(
            "ai.folder_access",
            folders = list("directories", &|d| d
                .as_str()
                .unwrap_or_default()
                .to_string())
        )
        .into_owned(),
        _ => list("rules", &|r| {
            let tool = r["toolName"].as_str().unwrap_or_default();
            match r["ruleContent"].as_str() {
                Some(content) => format!("{tool}({content})"),
                None => tool.to_string(),
            }
        }),
    };
    format!("{} : {} — {place}", t!("ai.always"), visible(&what))
}

/// An answer another agent offers: in the words of the plugin when it is the
/// plain one, else in its own, which say how far it goes.
pub fn choice_label(choice: &Choice, all: &[Choice]) -> String {
    let alone = all.iter().filter(|c| c.kind == choice.kind).count() == 1;
    match choice.kind.as_str() {
        "allow_once" if alone => t!("ai.allow").into_owned(),
        "reject_once" if alone => t!("ai.deny").into_owned(),
        // As OpenCode names it: it says no more than that.
        "allow_always" if alone && choice.name == "Always allow" => {
            t!("ai.allow_always").into_owned()
        }
        _ => visible(&choice.name),
    }
}

/// What a tool asks to do, in full.
fn asked(request: &Request) -> Vec<Node> {
    let input = &request.tool.input;
    let whole = match (request.tool.kind, request.tool.command()) {
        (Kind::Command, Some(command)) => command,
        _ if !request.diffs.is_empty() => {
            let mut files: Vec<String> = Vec::new();
            for diff in &request.diffs {
                let file = diff.path.display().to_string();
                if !files.contains(&file) {
                    files.push(file);
                }
            }
            files.join("\n")
        }
        _ => match (request.tool.name.as_str(), input["file_path"].as_str()) {
            ("Edit" | "Write" | "MultiEdit", Some(file)) => file.to_string(),
            _ if input.is_null() => request.tool.title.clone(),
            _ => serde_json::to_string_pretty(input).unwrap_or_default(),
        },
    };
    let long = whole.chars().count() > MOST_ASKED;
    let shown: String = whole.chars().take(MOST_ASKED).collect();
    let mut nodes = vec![mono(visible(&shown))];
    if long {
        nodes.push(text(t!("ai.truncated")).style(TextStyle::Error));
    }
    nodes
}

fn question_card(request: &Request, answers: &Answers) -> Vec<Node> {
    let id = &request.id;
    let questions = request.tool.input["questions"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut nodes = vec![heading(t!("ai.question"))];
    for (q, question) in questions.iter().enumerate() {
        nodes.push(text(visible(
            question["question"].as_str().unwrap_or_default(),
        )));
        let multi = question["multiSelect"] == true;
        for (o, option) in question["options"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let picked = answers.picked.get(&q).is_some_and(|p| p.contains(&o));
            let mark = match (multi, picked) {
                (true, true) => "☑",
                (true, false) => "☐",
                (false, true) => "◉",
                (false, false) => "○",
            };
            nodes.push(
                button(
                    format!(
                        "{mark} {}",
                        visible(option["label"].as_str().unwrap_or_default())
                    ),
                    format!("ask|{id}|pick|{q}|{o}"),
                )
                .button_style(if picked {
                    ButtonStyle::Outline
                } else {
                    ButtonStyle::Ghost
                }),
            );
            if let Some(more) = option["description"].as_str().filter(|d| !d.is_empty()) {
                nodes.push(muted(format!("      {}", visible(more))));
            }
        }
        nodes.push(input(
            format!("ask|{id}|own|{q}"),
            answers.own.get(&q).cloned().unwrap_or_default(),
            t!("ai.own_answer"),
        ));
    }
    let complete = !questions.is_empty()
        && (0..questions.len()).all(|q| {
            answers.picked.get(&q).is_some_and(|p| !p.is_empty())
                || answers.own.get(&q).is_some_and(|o| !o.trim().is_empty())
        });
    nodes.push(
        row([
            button(t!("ai.send_answer"), format!("ask|{id}|submit"))
                .button_style(ButtonStyle::Primary)
                .enabled(complete),
            button(t!("ai.dont_answer"), format!("ask|{id}|deny")),
        ])
        .spacing(6.0),
    );
    nodes
}

/// A permission another agent asks: its own answers, none with a reason.
fn choice_card(request: &Request, who: &str) -> Vec<Node> {
    let id = &request.id;
    let mut nodes = vec![heading(t!(
        "ai.asks_permission",
        agent = who,
        tool = visible(&request.tool.name)
    ))];
    nodes.extend(asked(request));
    if !request.description.is_empty() {
        // A plan to approve, or more on what it does.
        nodes.push(markdown(visible(&request.description)));
    }
    if !request.diffs.is_empty() {
        nodes.push(
            button(t!("ai.see_change"), format!("ask|{id}|diff"))
                .icon("file")
                .with_label(),
        );
    }
    let buttons = request.choices.iter().enumerate().map(|(i, choice)| {
        button(
            choice_label(choice, &request.choices),
            format!("ask|{id}|choose|{i}"),
        )
        .button_style(match choice.kind.as_str() {
            "allow_once" => ButtonStyle::Primary,
            "reject_once" | "reject_always" => ButtonStyle::Danger,
            _ => ButtonStyle::Accent,
        })
    });
    nodes.push(column(buttons).spacing(4.0));
    nodes
}

fn login_card(why: &str, logins: &[Login], who: &str) -> Node {
    let mut nodes = vec![
        text(t!("ai.login_needed", agent = who)).style(TextStyle::Error),
        muted(visible(why)),
        muted(t!("ai.login_hint", agent = who)),
    ];
    for login in logins {
        nodes.push(
            button(visible(&login.name), format!("login|{}", login.id))
                .button_style(ButtonStyle::Outline),
        );
        if !login.description.is_empty() {
            nodes.push(muted(visible(&login.description)));
        }
    }
    column(nodes).spacing(4.0)
}

fn ask_card(request: &Request, answers: &Answers, why: &str, who: &str) -> Node {
    let id = &request.id;
    let refusal = || {
        input(format!("ask|{id}|why"), why, t!("ai.why_refused"))
            .on_submit(format!("ask|{id}|deny"))
    };
    let mut nodes = vec![separator()];
    match request.tool.name.as_str() {
        _ if !request.choices.is_empty() => nodes.extend(choice_card(request, who)),
        "AskUserQuestion" => nodes.extend(question_card(request, answers)),
        "ExitPlanMode" => {
            nodes.push(heading(t!("ai.plan_ready")));
            nodes.push(markdown(
                request.tool.input["plan"].as_str().unwrap_or_default(),
            ));
            nodes.push(refusal());
            nodes.push(
                column([
                    button(t!("ai.approve_plan"), format!("ask|{id}|allow"))
                        .button_style(ButtonStyle::Primary),
                    button(t!("ai.approve_plan_edits"), format!("ask|{id}|plan_edits")),
                    button(t!("ai.keep_planning"), format!("ask|{id}|deny")),
                ])
                .spacing(4.0),
            );
        }
        tool => {
            nodes.push(heading(t!("ai.asks_permission", agent = who, tool = tool)));
            if !request.description.is_empty() {
                nodes.push(muted(visible(&request.description)));
            }
            nodes.extend(asked(request));
            if request.tool.kind == Kind::Write {
                nodes.push(
                    button(t!("ai.see_change"), format!("ask|{id}|diff"))
                        .icon("file")
                        .with_label(),
                );
            }
            nodes.push(refusal());
            nodes.push(
                row([
                    button(t!("ai.allow"), format!("ask|{id}|allow"))
                        .button_style(ButtonStyle::Primary),
                    button(t!("ai.deny"), format!("ask|{id}|deny"))
                        .button_style(ButtonStyle::Danger),
                ])
                .spacing(6.0),
            );
            for (i, rule) in request.suggestions.iter().enumerate() {
                nodes.push(
                    button(rule_label(rule), format!("ask|{id}|always|{i}"))
                        .button_style(ButtonStyle::Accent),
                );
            }
        }
    }
    nodes.push(separator());
    column(nodes).spacing(6.0)
}

fn conversation(state: &State) -> Node {
    let entries = &state.chat.entries;
    let who = state.who();
    let first = entries.len().saturating_sub(SHOWN);
    let mut nodes = Vec::new();
    if entries.is_empty() {
        nodes.push(muted(if state.loading {
            t!("ai.loading")
        } else if state.chat.session.is_some() && !state.acp.unused {
            t!("ai.resumed_empty")
        } else {
            t!("ai.empty", agent = who)
        }));
    }
    if first > 0 {
        nodes.push(muted(t!("ai.older_hidden", count = first)));
    }
    for (i, entry) in entries.iter().enumerate().skip(first) {
        nodes.push(match entry {
            Entry::User(said) => {
                column([space(4.0), heading(t!("ai.you")), text(said.clone())]).spacing(2.0)
            }
            Entry::Answer {
                text: said,
                writing,
            } => {
                let mut parts = vec![markdown(said.clone())];
                if !writing {
                    parts.push(row([
                        fill(),
                        picto("ai.copy", &format!("copy:{i}"), "copy"),
                    ]));
                }
                column(parts).spacing(2.0)
            }
            Entry::Tool { tool, state, side } => tool_line(tool, state, *side),
            Entry::Ask {
                request,
                answers,
                why,
                answer: None,
            } => ask_card(request, answers, why, &who),
            Entry::Ask {
                request,
                answer: Some(answer),
                ..
            } => muted(format!("🔒 {} — {answer}", visible(&request.tool.name))),
            Entry::Login { why, logins } => login_card(why, logins, &who),
            Entry::Error(said) => text(said.clone()).style(TextStyle::Error),
        });
    }
    if state.chat.busy && state.chat.pending() == 0 {
        nodes.push(muted(t!("ai.working", agent = who)));
    }
    scroll(column(nodes).spacing(8.0)).stick_to_bottom()
}

fn changed_files(state: &State) -> Node {
    let count = state.changes.files.len();
    if count == 0 {
        return space(0.0);
    }
    let arrow = if state.changes_open { "▾" } else { "▸" };
    let mut nodes = vec![button(
        format!("{arrow} {}", t!("ai.changed_files", count = count)),
        "changes.toggle",
    )
    .button_style(ButtonStyle::Ghost)];
    if state.changes_open {
        let rows: Vec<Node> = state
            .changes
            .files
            .iter()
            .enumerate()
            .map(|(i, (path, before))| {
                let name = state
                    .folder()
                    .and_then(|f| path.strip_prefix(f).ok().map(|p| p.to_path_buf()))
                    .unwrap_or_else(|| path.clone());
                row([
                    button(name.display().to_string(), format!("open:{i}"))
                        .button_style(ButtonStyle::Ghost),
                    fill(),
                    picto("ai.compare", &format!("diff:{i}"), "list-tree")
                        .enabled(*before != changes::Before::Unknown),
                ])
            })
            .collect();
        let tall = (rows.len() as f32 * 30.0).min(150.0);
        nodes.push(scroll(column(rows).spacing(0.0)).height(tall));
    }
    column(nodes).spacing(2.0)
}

/// Who the conversation is with, its model and how it asks, and whether the
/// files it changes are followed; then what there is to know of it.
fn session_bar(state: &State) -> [Node; 2] {
    let room = room(state);
    let who = state.who();
    let mut nodes = Vec::new();
    // `color`: that of the dot of a mode.
    let mut add =
        |id: String, options: Vec<String>, picked: Option<String>, color: Option<&str>| {
            let mark = if color.is_some() { 14.0 } else { 0.0 };
            let width = select_width(&options);
            let mut list = select(id, options, picked);
            if width > room - mark {
                list = list.width(room - mark);
            }
            let width = width.min(room - mark) + mark;
            nodes.push(match color {
                Some(color) => (width, row([dot(color), list]).spacing(6.0)),
                None => (width, list),
            });
        };
    add(
        "account".into(),
        state.agents.iter().map(Agent::label).collect(),
        state.agent().map(Agent::label),
        None,
    );
    let mut note = space(0.0);
    if state.is_acp() {
        let mut settings: Vec<_> = state
            .acp
            .settings
            .iter()
            .filter(|s| s.values.len() > 1)
            .collect();
        settings.sort_by_key(|s| match s.category.as_str() {
            "model" => 0,
            "mode" => 1,
            _ => 2,
        });
        let unknown = settings.is_empty() && !state.acp.open;
        for s in settings {
            let color = (s.category == "mode").then(|| agent_mode_color(&s.current));
            add(
                format!("setting|{}", s.id),
                s.values.iter().map(|(_, label)| label.clone()).collect(),
                s.label(),
                color,
            );
        }
        if state.acp.connecting == Some(state.generation) {
            note = muted(t!("ai.connecting", agent = who));
        } else {
            note = muted(t!("ai.agent_decides", agent = who));
            if unknown {
                let show = button(t!("ai.connect"), "connect").button_style(ButtonStyle::Outline);
                nodes.push((170.0, show));
            }
        }
    } else {
        add(
            "mode".into(),
            Mode::ALL.map(|m| t!(m.key()).into_owned()).to_vec(),
            Some(t!(state.mode.key()).into_owned()),
            Some(mode_color(state.mode)),
        );
        if state.mode == Mode::Bypass {
            note = text(t!("ai.bypass_warning")).style(TextStyle::Error);
        }
    }
    let follow = button(t!("ai.follow_short"), "follow")
        .icon("eye")
        .with_label()
        .tooltip(t!("ai.follow", agent = who))
        .active(state.follow);
    [flow(room, nodes, Some((90.0, follow))), note]
}

/// How full the conversation is, and what it cost.
fn usage(state: &State) -> Node {
    let chat = &state.chat;
    if chat.context_window == 0 {
        return space(0.0);
    }
    let percent = chat.context * 100 / chat.context_window;
    let mut line = t!("ai.context_used", percent = percent).into_owned();
    if chat.total_cost() > 0.0 {
        line.push_str(&format!(" · ${:.2}", chat.total_cost()));
    }
    muted(line)
}

pub fn panel(state: &State) -> Node {
    let who = state.who();
    let [header, note] = session_bar(state);
    let [place, sessions] = conversation_bar(state);
    let waiting = if state.chat.pending() > 0 {
        text(t!("ai.waiting_for_you", agent = who)).style(TextStyle::Error)
    } else {
        space(0.0)
    };
    let send = if state.chat.busy {
        button(t!("ai.stop"), "stop")
            .button_style(ButtonStyle::Danger)
            .icon("square")
            .with_label()
    } else {
        button(t!("ai.send"), "send")
            .button_style(ButtonStyle::Primary)
            .icon("play")
            .with_label()
    };
    let status = match &state.status {
        Some((parser, height)) => {
            let mut screen =
                crate::snapshot::screen("status", parser.screen(), std::path::Path::new(""), "");
            screen.cursor = None;
            screen.height = Some(*height);
            Node::Screen(Box::new(screen))
        }
        // Nothing to say: it still tells the room there is.
        None => {
            let screen = Screen {
                id: "status".into(),
                size: (1, state.status_cols),
                height: Some(1),
                ..Screen::default()
            };
            Node::Screen(Box::new(screen))
        }
    };
    // Always as many children: the field keeps the keyboard.
    column([
        header,
        note,
        place,
        sessions,
        conversation(state),
        changed_files(state),
        waiting,
        editor("prompt", state.draft.clone(), "")
            .on_submit("send")
            .height(78.0),
        row([send, muted(t!("ai.enter_hint")), usage(state)]).spacing(8.0),
        status,
    ])
    .spacing(6.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_does_not_fit_goes_to_the_next_row() {
        let rows = |room: f32| {
            let nodes = [100.0, 100.0, 100.0].map(|w| (w, space(0.0))).to_vec();
            let Node::Column { children, .. } = flow(room, nodes, Some((50.0, space(1.0)))) else {
                panic!("a column");
            };
            let count = |n: &Node| match n {
                Node::Row { children, .. } => children.len(),
                _ => 0,
            };
            children.iter().map(count).collect::<Vec<_>>()
        };
        // The last of the first row: what is at the right, after a filling.
        assert_eq!(rows(1000.0), [5]);
        assert_eq!(rows(270.0), [4, 1]);
        assert_eq!(rows(120.0), [3, 1, 1]);
        assert_eq!(one_line("a\n  b", 100.0), "a b");
        assert!(text_width(&one_line(&"word ".repeat(40), 100.0)) <= 110.0);
    }

    #[test]
    fn an_answer_that_says_how_far_it_goes_keeps_its_words() {
        let choice = |kind: &str, name: &str| Choice {
            id: name.into(),
            name: name.into(),
            kind: kind.into(),
        };
        let label = |all: &[Choice]| choice_label(&all[0], all);
        let plain = choice("allow_always", "Always allow");
        assert_eq!(
            label(std::slice::from_ref(&plain)),
            t!("ai.allow_always").into_owned()
        );
        let here = choice("allow_always", "Always allow edits here");
        assert_eq!(
            label(std::slice::from_ref(&here)),
            "Always allow edits here"
        );
        assert_eq!(label(&[plain, here]), "Always allow", "two: told apart");
    }
}
