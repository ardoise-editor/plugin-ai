//! The panel: the account and the mode, the conversations, the chat, what
//! waits for an answer, the field and the status line. Made from the state
//! only.

use std::collections::BTreeSet;

use ardoise_plugin::ui::*;
use rust_i18n::t;
use serde_json::Value;

use crate::acp::agents::AcpAgent;
use crate::acp::protocol::Login;
use crate::agent::{Agent, Choice, Kind, Progress, Request, Session, ToolUse};
use crate::changes;
use crate::chat::{is_list, summary, Answers, Entry, Message, ToolState};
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

/// The width of the narrowest characters.
const NARROWEST: f32 = 4.2;

/// About the width of a text of the interface.
fn text_width(text: &str) -> f32 {
    let wide = |c: char| match c {
        'i' | 'j' | 'l' | 't' | 'f' | 'r' | ' ' | '.' | ',' | ':' | '\'' | '|' | '/' => NARROWEST,
        'm' | 'w' | '%' | '@' => 11.0,
        c if c.is_uppercase() => 9.0,
        c if c.is_ascii() || c.is_alphabetic() && (c as u32) < 0x2e80 => 7.0,
        _ => 13.0,
    };
    text.chars().map(wide).sum()
}

/// On one line, no wider than `room`.
fn one_line(text: &str, room: f32) -> String {
    // What can't be seen is not measured: a text may be a whole log.
    let most = (room / NARROWEST) as usize + 2;
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() {
            line.push(' ');
        }
        line.extend(word.chars().take(most));
        if line.chars().count() >= most {
            break;
        }
    }
    let mut line: String = visible(&line).chars().take(most).collect();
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

const BETWEEN: f32 = 6.0;
/// Under it, the words that can be spared are.
const NARROW: f32 = 420.0;

/// Nodes with their widths, on as many rows as the room asks for: the editor
/// does not wrap a row. `end`: the width of what goes after the last.
fn rows(room: f32, nodes: Vec<(f32, Node)>, end: Option<f32>) -> Vec<Vec<Node>> {
    let mut rows: Vec<Vec<Node>> = vec![Vec::new()];
    let mut left = room;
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
    if end.is_some_and(|width| width > left) {
        // Not alone on its row: the last one goes down with it.
        let last = rows.last_mut().filter(|r| r.len() > 1).and_then(Vec::pop);
        rows.push(last.into_iter().collect());
    }
    rows
}

/// The same one under the other; `end` goes to the right of the last.
fn flow(room: f32, nodes: Vec<(f32, Node)>, end: Option<(f32, Node)>) -> Node {
    let mut rows = rows(room, nodes, end.as_ref().map(|(width, _)| *width));
    if let (Some((_, node)), Some(last)) = (end, rows.last_mut()) {
        last.extend([fill(), node]);
    }
    column(rows.into_iter().map(|r| row(r).spacing(BETWEEN))).spacing(BETWEEN)
}

fn centered(nodes: impl IntoIterator<Item = Node>) -> Node {
    row([fill()].into_iter().chain(nodes).chain([fill()])).spacing(BETWEEN)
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
        Entry::User(said) => Some(&said.text).filter(|t| !t.is_empty()),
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
    let left = (room - text_width(&place) - 162.0).clamp(80.0, 600.0);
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

/// What the paths of the folder of the conversation begin with.
fn folder_prefix(state: &State) -> String {
    state
        .folder()
        .map_or_else(String::new, |f| format!("{}/", f.display()))
}

/// Something the agent did, and what was answered when it asked.
struct Act<'a> {
    tool: &'a ToolUse,
    /// None: only the permission is known.
    state: Option<&'a ToolState>,
    side: bool,
    answer: Option<&'a str>,
    /// What a command printed.
    output: &'a str,
}

/// What is drawn together, between two things said.
enum Part<'a> {
    /// Thought, or being so.
    Thought(&'a str, bool),
    Act(Act<'a>),
}

impl<'a> Part<'a> {
    fn act(&self) -> Option<&Act<'a>> {
        match self {
            Part::Act(act) => Some(act),
            Part::Thought(..) => None,
        }
    }
}

/// Whether an entry is drawn with those around it, as what was done.
fn is_act(entry: &Entry) -> bool {
    matches!(
        entry,
        Entry::Tool { .. }
            | Entry::Thought { .. }
            | Entry::Ask {
                answer: Some(_),
                ..
            }
    )
}

/// What entries that follow each other did: a permission goes with its tool.
/// `asked`: the tools that wait, which their permission shows.
fn parts<'a>(entries: &'a [Entry], asked: &[&str]) -> Vec<Part<'a>> {
    let mut parts: Vec<Part> = Vec::new();
    for entry in entries {
        match entry {
            Entry::Tool { tool, .. } if asked.contains(&tool.id.as_str()) => {}
            // Shown as the list it makes.
            Entry::Tool {
                tool, side: false, ..
            } if is_list(tool) => {}
            Entry::Thought { text, writing } => parts.push(Part::Thought(text, *writing)),
            Entry::Tool {
                tool,
                state,
                side,
                output,
            } => parts.push(Part::Act(Act {
                tool,
                state: Some(state),
                side: *side,
                answer: None,
                output,
            })),
            Entry::Ask {
                request, answer, ..
            } => {
                let answer = answer.as_deref();
                let known = parts.iter_mut().rev().find_map(|p| match p {
                    Part::Act(act) if act.tool.id == request.tool.id => Some(act),
                    _ => None,
                });
                match known {
                    Some(act) => act.answer = answer,
                    None => parts.push(Part::Act(Act {
                        tool: &request.tool,
                        state: None,
                        side: false,
                        answer,
                        output: "",
                    })),
                }
            }
            _ => {}
        }
    }
    parts
}

/// How what was done is drawn.
struct Look<'a> {
    room: f32,
    /// That of the conversation, left out of the paths.
    folder: &'a str,
    /// The commands whose output is shown.
    outputs: &'a BTreeSet<String>,
}

/// The most of what a command printed shown without scrolling, in pixels.
const OUTPUT: f32 = 220.0;

/// What a command printed.
fn output(text: &str, room: f32) -> Node {
    let cols = (room / 7.5).max(10.0) as usize;
    let lines = text.lines().map(|l| l.chars().count() / cols + 1);
    let height = lines.sum::<usize>() as f32 * 17.0 + 6.0;
    scroll(mono(visible(text))).height(height.min(OUTPUT))
}

/// An answer as a pill; a rule, which is long, is only said to be one.
fn answer_pill(answer: &str) -> (String, Tone) {
    let always = t!("ai.always_allowed");
    if answer == t!("ai.denied") {
        (answer.into(), Tone::Warn)
    } else if answer == always || is_rule(answer) {
        (always.into_owned(), Tone::Good)
    } else {
        (cut(answer, 24), Tone::Quiet)
    }
}

fn is_rule(answer: &str) -> bool {
    answer.starts_with(&format!("{} : ", t!("ai.always")))
}

/// `pill`: its answer is said here, not above.
fn act_line(act: &Act, pill: bool, look: &Look) -> Node {
    let mark = match act.state {
        Some(ToolState::Running) => "…",
        Some(ToolState::Failed(_)) => "✗",
        Some(ToolState::Done) | None => "✓",
    };
    let indent = if act.side { "↳ " } else { "" };
    let what = visible(&summary(act.tool));
    let what = what.strip_prefix(look.folder).unwrap_or(&what).to_string();
    // A command says it all; a file does not say what was done of it.
    let what = if act.tool.kind == Kind::Command && !what.is_empty() {
        what
    } else {
        format!("{} {what}", visible(&act.tool.name))
    };
    let mut line = vec![muted(format!("{indent}{mark}")), column([mono(what)])];
    if let Some(answer) = act.answer.filter(|_| pill) {
        let (text, tone) = answer_pill(answer);
        line.push(badge(text, tone));
    }
    let shown = look.outputs.contains(&act.tool.id);
    if !act.output.is_empty() {
        let action = format!("output|{}", act.tool.id);
        line.push(picto("ai.output", &action, "terminal").active(shown));
    }
    let mut lines = vec![row(line).spacing(6.0).top()];
    if shown {
        lines.push(output(act.output, look.room));
    }
    if let Some(rule) = act.answer.filter(|a| is_rule(a)) {
        lines.push(muted(rule));
    }
    let denied = act.answer == Some(t!("ai.denied").as_ref());
    match act.state {
        Some(ToolState::Failed(why)) if !why.is_empty() && !denied && !shown => {
            lines.push(text(cut(&visible(why), 300)).style(TextStyle::Error));
        }
        _ => {}
    }
    column(lines).spacing(2.0)
}

fn thought(text: &str) -> Node {
    muted(visible(text.trim()))
}

/// What was thought, on one line that opens.
fn thoughts(parts: &[Part], first: usize, open: bool, room: f32) -> Option<Node> {
    let all: Vec<(&str, bool)> = parts
        .iter()
        .filter_map(|p| match p {
            Part::Thought(text, writing) => Some((*text, *writing)),
            Part::Act(_) => None,
        })
        .collect();
    let (last, writing) = all.last()?;
    let label = if *writing {
        t!("ai.thinking")
    } else {
        t!("ai.thought")
    };
    // While it thinks: where it is.
    let said = if *writing {
        last.trim().lines().last().unwrap_or_default()
    } else {
        all[0].0
    };
    let left = room - text_width(&label) - 60.0;
    let head = tree_item("all", label)
        .detail(one_line(&said.replace("**", ""), left.max(40.0)))
        .expandable()
        .expanded(open);
    let mut nodes = vec![tree(format!("group|{first}"), [head])];
    if open {
        nodes.extend(all.iter().map(|(text, _)| thought(text)));
    }
    Some(column(nodes).spacing(4.0))
}

/// What was done between two things said, on one line that opens. `first`:
/// where it begins in the conversation.
fn work(parts: &[Part], first: usize, open: bool, look: &Look) -> Node {
    let room = look.room;
    let acts: Vec<&Act> = parts.iter().filter_map(Part::act).collect();
    if acts.len() < 2 {
        let mut nodes: Vec<Node> = thoughts(parts, first, open, room).into_iter().collect();
        if let [act] = acts[..] {
            let before = matches!(parts.first(), Some(Part::Act(_)));
            let at = if before { 0 } else { nodes.len() };
            nodes.insert(at, act_line(act, true, look));
        }
        return column(nodes).spacing(4.0);
    }
    let acts = acts.as_slice();
    let count = acts.len();
    let label = if acts.iter().all(|a| a.tool.kind == Kind::Command) {
        t!("ai.commands", count = count)
    } else {
        t!("ai.actions", count = count)
    };
    let mut names: Vec<String> = Vec::new();
    for act in acts {
        let command = act
            .tool
            .command()
            .filter(|_| act.tool.kind == Kind::Command);
        let name = command
            .as_deref()
            .and_then(|c| c.split_whitespace().next())
            .unwrap_or(&act.tool.name);
        let name = cut(&visible(name), 20);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let is =
        |wanted: fn(&ToolState) -> bool| acts.iter().filter(move |a| a.state.is_some_and(wanted));
    let thinks = matches!(parts.last(), Some(Part::Thought(_, true)));
    let running = thinks || is(|s| *s == ToolState::Running).count() > 0;
    let refused = t!("ai.denied");
    let denied = acts
        .iter()
        .filter(|a| a.answer == Some(refused.as_ref()))
        .count();
    // Refused, it failed too: said once.
    let failed = is(|s| matches!(s, ToolState::Failed(_)))
        .filter(|a| a.answer != Some(refused.as_ref()))
        .count();
    let end = if running {
        t!("ai.actions_running")
    } else if failed + denied == 0 && room < NARROW {
        "✓".into()
    } else if failed + denied == 0 {
        t!("ai.actions_done")
    } else {
        "".into()
    };
    // One pill: what went wrong first, else the answer they all had (those
    // that were not asked had none).
    let mut answers = acts.iter().map(|a| a.answer.map(answer_pill));
    let all = answers.next().flatten();
    let all = all.filter(|one| answers.all(|a| a.as_ref() == Some(one)));
    let same = failed == 0 && all.is_some();
    let count = |key: &str, count: usize| (t!(key, count = count).into_owned(), Tone::Warn);
    let pill = if failed > 0 {
        Some(count("ai.actions_failed", failed))
    } else if denied > 0 && !same {
        Some(count("ai.actions_denied", denied))
    } else {
        all
    };
    let beside = pill
        .as_ref()
        .map_or(0.0, |(text, _)| text_width(text) + 20.0);
    let left = room - text_width(&label) - text_width(&end) - beside - 60.0;
    let names = one_line(&format!("· {}", names.join(", ")), left.max(40.0));
    let mut head = tree_item("all", label)
        .detail(format!("{names} {end}"))
        .expandable()
        .expanded(open);
    if let Some((text, tone)) = pill {
        head = head.status(text, tone);
    }
    let mut nodes = vec![tree(format!("group|{first}"), [head])];
    if open {
        nodes.extend(parts.iter().map(|part| match part {
            Part::Thought(text, _) => thought(text),
            Part::Act(act) => act_line(act, !same, look),
        }));
    }
    column(nodes).spacing(4.0)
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

/// The answer given, as it is told afterwards.
pub fn choice_answer(choice: &Choice, all: &[Choice]) -> String {
    let label = choice_label(choice, all);
    for (asked, answered) in [
        ("ai.allow", "ai.allowed"),
        ("ai.deny", "ai.denied"),
        ("ai.allow_always", "ai.always_allowed"),
    ] {
        if label == t!(asked) {
            return t!(answered).into_owned();
        }
    }
    label
}

/// The lines an edit adds and takes away, when what it replaces is known.
fn line_count(request: &Request) -> Option<(usize, usize)> {
    let input = &request.tool.input;
    let pieces: Vec<(&str, &str)> = if !request.diffs.is_empty() {
        let both = |d: &crate::agent::Diff| d.old.is_some();
        if !request.diffs.iter().all(both) {
            return None;
        }
        let piece = request.diffs.iter();
        piece
            .map(|d| (d.old.as_deref().unwrap_or_default(), d.new.as_str()))
            .collect()
    } else {
        let one = std::slice::from_ref(input);
        let edits = input["edits"].as_array().map_or(one, Vec::as_slice);
        let piece = |e: &Value| e["replace_all"] != true && e["old_string"].is_string();
        if !edits.iter().all(piece) {
            return None;
        }
        edits
            .iter()
            .map(|e| {
                (
                    e["old_string"].as_str().unwrap_or_default(),
                    e["new_string"].as_str().unwrap_or_default(),
                )
            })
            .collect()
    };
    let mut count = (0, 0);
    for (old, new) in pieces {
        let (old, new): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
        // Drawn often: two files with nothing in common are not looked at
        // for long.
        let soon = std::time::Instant::now() + std::time::Duration::from_millis(10);
        let found = similar::capture_diff_slices_deadline(
            similar::Algorithm::Myers,
            &old,
            &new,
            Some(soon),
        );
        for op in found
            .iter()
            .filter(|op| op.tag() != similar::DiffTag::Equal)
        {
            count.0 += op.new_range().len();
            count.1 += op.old_range().len();
        }
    }
    Some(count)
}

/// Who wants to do what.
fn wants(request: &Request, who: &str) -> Node {
    let title = match request.tool.kind {
        Kind::Write => t!("ai.wants_edit", agent = who),
        Kind::Command => t!("ai.wants_run", agent = who),
        Kind::Other => {
            let tool = visible(&request.tool.name);
            t!("ai.asks_permission", agent = who, tool = tool)
        }
    };
    heading(title).icon("triangle-alert")
}

/// What a tool asks to do, in full.
fn asked(request: &Request, folder: &str) -> Vec<Node> {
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
            ("Edit" | "Write" | "MultiEdit", Some(file)) => {
                let file = file.strip_prefix(folder).unwrap_or(file);
                format!("{} {file}", request.tool.name)
            }
            _ if input.is_null() => request.tool.title.clone(),
            _ => serde_json::to_string_pretty(input).unwrap_or_default(),
        },
    };
    let long = whole.chars().count() > MOST_ASKED;
    let shown: String = whole.chars().take(MOST_ASKED).collect();
    let mut shown = visible(&shown);
    if let Some((more, less)) = line_count(request).filter(|_| request.tool.kind == Kind::Write) {
        shown.push_str(&format!("  +{more} -{less}"));
    }
    let mut nodes = vec![mono(shown)];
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
fn choice_card(state: &State, request: &Request, who: &str, room: f32) -> Vec<Node> {
    let id = &request.id;
    let mut nodes = vec![wants(request, who)];
    nodes.extend(asked(request, &folder_prefix(state)));
    if !request.description.is_empty() {
        // A plan to approve, or more on what it does.
        nodes.push(markdown(visible(&request.description)));
    }
    let mut buttons: Vec<Node> = request
        .choices
        .iter()
        .enumerate()
        .map(|(i, choice)| {
            button(
                choice_label(choice, &request.choices),
                format!("ask|{id}|choose|{i}"),
            )
            .button_style(match choice.kind.as_str() {
                "allow_once" => ButtonStyle::Primary,
                "reject_once" | "reject_always" => ButtonStyle::Danger,
                _ => ButtonStyle::Accent,
            })
        })
        .collect();
    if !request.diffs.is_empty() {
        buttons.insert(1.min(buttons.len()), see_change(id));
    }
    nodes.push(buttons_row(buttons, room));
    nodes
}

fn see_change(id: &str) -> Node {
    button(t!("ai.see_change"), format!("ask|{id}|diff"))
        .icon("file")
        .with_label()
}

fn with_width(node: Node) -> (f32, Node) {
    let width = match &node {
        Node::Button {
            label, icon, menu, ..
        } => {
            let picto = if icon.is_some() { 22.0 } else { 0.0 };
            let chevron = if menu.is_empty() { 0.0 } else { 18.0 };
            text_width(label) + 24.0 + picto + chevron
        }
        _ => 0.0,
    };
    (width, node)
}

/// Buttons side by side, on as many rows as it takes.
fn buttons_row(buttons: Vec<Node>, room: f32) -> Node {
    flow(room, buttons.into_iter().map(with_width).collect(), None)
}

/// The room inside a card.
fn card_room(state: &State) -> f32 {
    room(state) - 30.0
}

/// A path as a shell reads it.
fn quoted(path: &std::path::Path) -> String {
    let path = path.display().to_string();
    let plain = |c: char| c.is_alphanumeric() || "/._-".contains(c);
    if path.chars().all(plain) {
        path
    } else {
        format!("'{}'", path.replace('\'', "'\\''"))
    }
}

/// How to log in the account shown, in a terminal.
pub fn login_command(state: &State) -> Option<String> {
    let Some(Agent::Claude(account)) = state.agent() else {
        return None;
    };
    let program = account.program.as_deref().map_or("claude".into(), quoted);
    Some(if account.standard {
        format!("{program} /login")
    } else {
        format!(
            "CLAUDE_CONFIG_DIR={} {program} /login",
            quoted(&account.dir)
        )
    })
}

fn login_card(state: &State, why: &str, logins: &[Login]) -> Node {
    let who = state.who();
    let mut nodes = vec![text(t!("ai.login_needed", agent = who)).style(TextStyle::Error)];
    // Said by the title already.
    if !why.starts_with("Not logged in") {
        nodes.push(muted(visible(why)));
    }
    let mut buttons = Vec::new();
    match login_command(state) {
        Some(command) => {
            nodes.push(muted(t!("ai.login_terminal")));
            nodes.push(mono(command));
        }
        None => nodes.push(muted(t!("ai.login_hint", agent = who))),
    }
    // Its own command would log in the usual account.
    if let Some(Agent::Acp(AcpAgent {
        folder: Some((variable, folder)),
        ..
    })) = state.agent()
    {
        nodes.push(muted(t!("ai.login_account")));
        nodes.push(mono(format!("{variable}={}", quoted(folder))));
    }
    for login in logins {
        if !login.description.is_empty() {
            nodes.push(muted(visible(&login.description)));
        }
        buttons.push(
            button(visible(&login.name), format!("login|{}", login.id))
                .button_style(ButtonStyle::Accent),
        );
    }
    let now = state.agent().map(Agent::label);
    let others: Vec<MenuItem> = state
        .agents
        .iter()
        .map(Agent::label)
        .filter(|label| Some(label) != now.as_ref())
        .map(|label| MenuItem::new(label.clone(), format!("account|{label}")))
        .collect();
    if !others.is_empty() {
        buttons.push(
            button(t!("ai.choose_account"), "")
                .icon("users")
                .with_label()
                .dropdown(others),
        );
    }
    if login_command(state).is_some() {
        buttons.push(
            button(t!("ai.login_copy"), "login.copy")
                .button_style(ButtonStyle::Accent)
                .icon("copy")
                .with_label(),
        );
    }
    nodes.push(buttons_row(buttons, card_room(state)));
    card(nodes).spacing(8.0)
}

fn ask_card(state: &State, request: &Request, answers: &Answers, why: &str) -> Node {
    let id = &request.id;
    let who = state.who();
    let room = card_room(state);
    let refusal = || {
        input(format!("ask|{id}|why"), why, t!("ai.why_refused"))
            .on_submit(format!("ask|{id}|deny"))
    };
    let deny =
        |key: &str| button(t!(key), format!("ask|{id}|deny")).button_style(ButtonStyle::Danger);
    let allow =
        |key: &str| button(t!(key), format!("ask|{id}|allow")).button_style(ButtonStyle::Primary);
    let nodes = match request.tool.name.as_str() {
        _ if !request.choices.is_empty() => choice_card(state, request, &who, room),
        "AskUserQuestion" => question_card(request, answers),
        "ExitPlanMode" => vec![
            heading(t!("ai.plan_ready")),
            markdown(request.tool.input["plan"].as_str().unwrap_or_default()),
            refusal(),
            buttons_row(
                vec![
                    allow("ai.approve_plan"),
                    button(t!("ai.approve_plan_edits"), format!("ask|{id}|plan_edits")),
                    button(t!("ai.keep_planning"), format!("ask|{id}|deny")),
                ],
                room,
            ),
        ],
        _ => {
            let mut nodes = vec![wants(request, &who)];
            if !request.description.is_empty() {
                nodes.push(muted(visible(&request.description)));
            }
            nodes.extend(asked(request, &folder_prefix(state)));
            nodes.push(refusal());
            let mut buttons = vec![allow("ai.allow")];
            if request.tool.kind == Kind::Write {
                buttons.push(see_change(id));
            }
            for (i, rule) in request.suggestions.iter().enumerate() {
                buttons.push(
                    button(rule_label(rule), format!("ask|{id}|always|{i}"))
                        .button_style(ButtonStyle::Accent),
                );
            }
            buttons.push(deny("ai.deny"));
            nodes.push(buttons_row(buttons, room));
            nodes
        }
    };
    card(nodes).spacing(8.0)
}

/// What a new conversation may begin with.
pub const SUGGESTIONS: [&str; 4] = [
    "ai.suggest_explain",
    "ai.suggest_bug",
    "ai.suggest_tests",
    "ai.suggest_review",
];

/// Nothing said yet: where and how the agent works, and ways to begin.
fn beginning(state: &State) -> Vec<Node> {
    let folder = state
        .folder()
        .map_or_else(String::new, |f| folders::brief(f, &state.home));
    let place = t!("ai.empty_folder", folder = folder);
    // Another agent: what it asks is said under its settings.
    let how = (!state.is_acp()).then(|| match state.mode {
        Mode::Ask => t!("ai.will_ask"),
        Mode::AcceptEdits => t!("ai.will_edit"),
        Mode::Plan => t!("ai.will_plan"),
        Mode::Auto => t!("ai.will_auto"),
        Mode::DontAsk => t!("ai.will_refuse"),
        Mode::Bypass => t!("ai.will_bypass"),
    });
    let room = room(state);
    let mut nodes = vec![
        space(24.0),
        centered([text(t!("ai.empty", agent = state.who())).style(TextStyle::Heading)]),
    ];
    match how {
        Some(how) if text_width(&place) + text_width(&how) < room => {
            nodes.push(centered([muted(format!("{place} · {how}"))]));
        }
        how => nodes.extend(
            [Some(place), how]
                .into_iter()
                .flatten()
                .map(|line| centered([muted(line)])),
        ),
    }
    nodes.push(space(4.0));
    let buttons = SUGGESTIONS.iter().enumerate().map(|(i, key)| {
        with_width(button(t!(*key), format!("suggest|{i}")).button_style(ButtonStyle::Outline))
    });
    nodes.extend(
        rows(room, buttons.collect(), None)
            .into_iter()
            .map(centered),
    );
    nodes
}

fn conversation(state: &State) -> Node {
    let entries = &state.chat.entries;
    let who = state.who();
    let room = room(state);
    let look = Look {
        room,
        folder: &folder_prefix(state),
        outputs: &state.chat.outputs,
    };
    let mut first = entries.len().saturating_sub(SHOWN);
    // What was done together stays so.
    while first > 0 && first < entries.len() && is_act(&entries[first - 1]) {
        first -= 1;
    }
    let mut nodes = Vec::new();
    if entries.is_empty() {
        if state.loading {
            nodes.push(muted(t!("ai.loading")));
        } else if state.chat.session.is_some() && !state.acp.unused {
            nodes.push(muted(t!("ai.resumed_empty")));
        } else {
            nodes.extend(beginning(state));
        }
    }
    if first > 0 {
        nodes.push(muted(t!("ai.older_hidden", count = first)));
    }
    let asked: Vec<&str> = entries
        .iter()
        .filter_map(|e| match e {
            Entry::Ask {
                request,
                answer: None,
                ..
            } => Some(request.tool.id.as_str()),
            _ => None,
        })
        .collect();
    let mut i = first;
    while let Some(entry) = entries.get(i) {
        let begin = i;
        i += entries[i..].iter().take_while(|e| is_act(e)).count();
        if i > begin {
            let open = state.chat.open.contains(&begin);
            let parts = parts(&entries[begin..i], &asked);
            if !parts.is_empty() {
                nodes.push(work(&parts, begin, open, &look));
            }
            continue;
        }
        i += 1;
        nodes.push(match entry {
            Entry::User(said) => {
                let mut nodes = vec![space(4.0), text(t!("ai.you")).style(TextStyle::Caption)];
                if !said.pictures.is_empty() {
                    let tile = |path: &std::path::PathBuf| (SEEN.0, seen(state, path, SEEN.1));
                    nodes.push(flow(room, said.pictures.iter().map(tile).collect(), None));
                }
                if !said.text.is_empty() {
                    nodes.push(text(said.text.clone()));
                }
                column(nodes).spacing(2.0)
            }
            Entry::Answer {
                text: said,
                writing,
            } => {
                let mut parts = vec![column([markdown(said.clone())])];
                if !writing {
                    parts.push(picto("ai.copy", &format!("copy:{begin}"), "copy"));
                }
                row(parts).top()
            }
            Entry::Ask {
                request,
                answers,
                why,
                answer: None,
            } => ask_card(state, request, answers, why),
            // Drawn with what was done.
            Entry::Tool { .. } | Entry::Thought { .. } | Entry::Ask { .. } => space(0.0),
            Entry::Login { why, logins } => login_card(state, why, logins),
            Entry::Error(said) => text(said.clone()).style(TextStyle::Error),
        });
    }
    if state.chat.busy && state.chat.pending() == 0 {
        nodes.push(muted(t!("ai.working", agent = who)));
    }
    scroll(column(nodes).spacing(8.0)).stick_to_bottom()
}

/// Whether the list of what is to do is unfolded.
pub fn todos_shown(state: &State) -> bool {
    let left = |t: &crate::agent::Todo| t.progress != Progress::Done;
    // Folded when there is more to show over the field: the conversation
    // needs its room.
    let alone = state.queue.is_empty() && state.attached.is_empty();
    let open = state.chat.todos_open;
    open.unwrap_or_else(|| alone && state.chat.todos.iter().any(left))
}

/// What the assistant has to do, and how far it is.
fn todos(state: &State) -> Node {
    let todos = &state.chat.todos;
    if todos.is_empty() {
        return space(0.0);
    }
    let room = room(state) - 40.0;
    let done = todos.iter().filter(|t| t.progress == Progress::Done);
    let count = t!("ai.todos", done = done.count(), all = todos.len());
    let open = todos_shown(state);
    let arrow = if open { "▾" } else { "▸" };
    let mut head =
        vec![button(format!("{arrow} {count}"), "todos").button_style(ButtonStyle::Ghost)];
    let now = todos.iter().find(|t| t.progress == Progress::Doing);
    if let Some(now) = now.filter(|_| !open) {
        let left = room - text_width(&count) - 30.0;
        head.push(muted(one_line(&now.text, left.max(40.0))));
    }
    let mut nodes = vec![row(head).spacing(6.0)];
    if open {
        let line = |todo: &crate::agent::Todo| {
            let said = one_line(&todo.text, room);
            match todo.progress {
                Progress::Done => muted(format!("✓ {said}")),
                Progress::Doing => heading(format!("▸ {said}")),
                Progress::Todo => text(format!("○ {said}")),
            }
        };
        let tall = (todos.len() as f32 * 23.0).min(160.0);
        let lines = column(todos.iter().map(line)).spacing(4.0);
        nodes.push(scroll(lines).height(tall));
    }
    column(nodes).spacing(2.0)
}

/// What waits for the assistant to be done.
fn queued(state: &State) -> Option<Node> {
    if state.queue.is_empty() {
        return None;
    }
    let room = room(state) - 100.0;
    let line = |(i, message): (usize, &Message)| {
        let count = message.pictures.len();
        let mut said = message.text.clone();
        if count > 0 {
            said = format!("{} {said}", t!("ai.pictures", count = count));
        }
        row([
            muted("↳"),
            text(one_line(&said, room.max(60.0))),
            fill(),
            picto("ai.queue_edit", &format!("queue.edit|{i}"), "pencil"),
            picto("ai.queue_drop", &format!("queue.drop|{i}"), "x"),
        ])
        .spacing(4.0)
    };
    let title = muted(t!("ai.queued", agent = state.who()));
    let lines = state.queue.iter().enumerate().map(line);
    Some(card([title].into_iter().chain(lines)).spacing(2.0))
}

/// The room of a picture: beside the field, and in the conversation.
/// As wide as it may be, and its height.
const TILE: (f32, f32) = (96.0, 48.0);
const SEEN: (f32, f32) = (200.0, 100.0);

fn seen(state: &State, path: &std::path::Path, height: f32) -> Node {
    if state.draws_pictures {
        return picture(path, height);
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    muted(one_line(&name, 2.0 * height)).icon("file")
}

/// The pictures given with what is typed.
fn attached(state: &State) -> Option<Node> {
    if state.attached.is_empty() {
        return None;
    }
    let tile = |(i, path): (usize, &std::path::PathBuf)| {
        let tile = row([
            seen(state, path, TILE.1),
            picto("ai.picture_drop", &format!("attached.drop|{i}"), "x"),
        ]);
        (TILE.0 + 32.0, tile.spacing(2.0))
    };
    let tiles = state.attached.iter().enumerate().map(tile).collect();
    Some(flow(room(state), tiles, None))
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
        let (models, picked) = state.claude_models();
        let label = models.iter().find(|(value, _)| *value == picked);
        add(
            "model".into(),
            models.iter().map(|(_, label)| label.clone()).collect(),
            label.map(|(_, label)| label.clone()),
            None,
        );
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

/// How full the conversation is, and what it cost; with its width.
fn usage(state: &State) -> Option<(f32, Node)> {
    let chat = &state.chat;
    let new = chat.session.is_none() && chat.entries.is_empty() && !state.is_acp();
    if chat.context_window == 0 && !new {
        return None;
    }
    let percent = (chat.context * 100)
        .checked_div(chat.context_window)
        .unwrap_or_default();
    let color = match percent {
        0..=69 => ASKS,
        70..=89 => EDITS,
        _ => ALL,
    };
    let full = percent.min(100) as f32 * 0.39;
    let svg = format!(
"<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 40 6'><rect x='.5' y='.5' width='39' height='5' rx='2.5' fill='none' stroke='{UNKNOWN}'/><rect x='.5' y='.5' width='{full}' height='5' rx='2.5' fill='{color}'/></svg>"
    );
    let gauge = Node::Image {
        svg,
        height: Some(6.0),
    };
    let mut said = format!("{percent} %");
    if chat.total_cost() > 0.0 {
        said.push_str(&format!(" · ${:.2}", chat.total_cost()));
    }
    if room(state) > NARROW {
        said = format!("{} {said}", t!("ai.context"));
    }
    let width = 46.0 + text_width(&said);
    let nodes = [column([gauge]).width(40.0), muted(said)];
    Some((width, row(nodes).spacing(6.0)))
}

/// Under the field: its keys, how full the conversation is, the button.
fn foot(state: &State) -> Node {
    let send = if state.chat.busy {
        let again = state.chat.stopping || state.acp.stopping;
        button(t!(if again { "ai.stop_now" } else { "ai.stop" }), "stop")
            .button_style(ButtonStyle::Danger)
            .icon("square")
            .with_label()
    } else {
        button(t!("ai.send"), "send")
            .button_style(ButtonStyle::Primary)
            .icon("play")
            .with_label()
    };
    let (mut beside, send) = with_width(send);
    // While it works, what is sent waits.
    let queue = state.chat.busy.then(|| picto("ai.queue", "send", "play"));
    if queue.is_some() {
        beside += 34.0;
    }
    let usage = usage(state);
    let left = room(state) - beside - usage.as_ref().map_or(0.0, |(width, _)| *width) - 66.0;
    let hint = ["ai.enter_hint_full", "ai.enter_hint", "ai.enter_hint_short"]
        .into_iter()
        .map(|key| t!(key))
        .find(|hint| text_width(hint) <= left);
    let mut nodes = vec![
        picto("ai.add_file", "add", "plus"),
        muted(hint.unwrap_or_default()),
        fill(),
    ];
    nodes.extend(usage.map(|(_, node)| node));
    nodes.extend(queue);
    nodes.push(send);
    row(nodes).spacing(8.0)
}

/// The lines the field shows: those of its text, within reason.
pub fn field_lines(state: &State) -> usize {
    // As the editor draws it: 7.5 pixels a character, within its frame.
    let cols = ((room(state) - 18.0) / 7.5).max(10.0) as usize;
    let lines = state.draft.split('\n');
    let lines: usize = lines.map(|l| l.chars().count() / cols + 1).sum();
    lines.clamp(5, 12)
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
    let height = field_lines(state) as f32 * 16.25 + 18.0;
    let height = state.field_height.unwrap_or(height);
    // Always as many children: the field keeps the keyboard.
    column([
        header,
        note,
        place,
        sessions,
        conversation(state),
        changed_files(state),
        todos(state),
        waiting,
        column(queued(state).into_iter().chain(attached(state))).spacing(6.0),
        editor("prompt", state.draft.clone(), "")
            .on_submit("send")
            .on_attach("attach")
            .on_resize("height")
            .complete_after(['/', '@'])
            .height(height),
        foot(state),
        status,
    ])
    .spacing(6.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lines_of_an_edit_are_counted_when_they_are_known() {
        let count = |input: Value| {
            let tool = crate::claude::protocol::tool("a", "Edit", &input);
            line_count(&Request {
                tool,
                ..Request::default()
            })
        };
        let edit = |old: &str, new: &str| serde_json::json!({"old_string": old, "new_string": new});
        assert_eq!(count(edit("a", "b\nc\nd")), Some((3, 1)));
        assert_eq!(count(edit("a\nb\nc", "a\nx\nc")), Some((1, 1)));
        assert_eq!(count(edit("a\na", "a")), Some((0, 1)));
        // Far from each other: what is between is the same.
        let lines: Vec<String> = (0..200).map(|i| format!("{i}.")).collect();
        let old = lines.join("\n");
        let new = old.replace("\n3.\n", "\nx\n").replace("\n190.\n", "\ny\n");
        assert_eq!(count(edit(&old, &new)), Some((2, 2)));
        let many = serde_json::json!({"edits": [edit("a", "b"), edit("", "c")]});
        assert_eq!(count(many), Some((2, 1)));
        // A whole file, or the same piece wherever it is: not known.
        assert_eq!(count(serde_json::json!({"content": "x"})), None);
        let mut all = edit("a", "b");
        all["replace_all"] = true.into();
        assert_eq!(count(all), None);
    }

    #[test]
    fn what_was_done_is_one_line_that_opens() {
        let used =
            |id: &str, name: &str, input: Value| crate::claude::protocol::tool(id, name, &input);
        let ran = |id: &str, command: &str, state| Entry::Tool {
            tool: used(id, "Bash", serde_json::json!({"command": command})),
            state,
            output: format!("printed by {id}"),
            side: false,
        };
        let answered = |id: &str, answer: &str| Entry::Ask {
            request: Request {
                tool: used(id, "Bash", Value::Null),
                ..Request::default()
            },
            answers: Answers::default(),
            why: String::new(),
            answer: Some(answer.into()),
        };
        let look = |outputs| Look {
            room: 900.0,
            folder: "/a/",
            outputs,
        };
        let none = BTreeSet::new();
        let drawn = |entries: &[Entry], open| {
            let work = work(&parts(entries, &[]), 3, open, &look(&none));
            serde_json::to_string(&work).unwrap()
        };
        let always = t!("ai.always_allowed").into_owned();
        let mut entries = vec![
            ran("a", "grep -n x", ToolState::Done),
            answered("a", &always),
            ran("b", "sed -n 1p", ToolState::Done),
            answered("b", &always),
        ];
        let closed = drawn(&entries, false);
        for part in ["group|3", "2 commands", "grep, sed", "done", &always] {
            assert!(closed.contains(part), "{part}: {closed}");
        }
        assert!(!closed.contains("sed -n 1p"), "{closed}");
        assert!(drawn(&entries, true).contains("sed -n 1p"));
        // What went wrong is seen without opening, and why once open.
        entries.push(ran("c", "cat x", ToolState::Failed("No such file".into())));
        assert!(drawn(&entries, false).contains("1 failed"));
        assert!(drawn(&entries, true).contains("No such file"));
        // Only one was asked: the others were not refused.
        let denied = t!("ai.denied").into_owned();
        let mixed = [
            ran("a", "ls", ToolState::Done),
            ran("b", "cat y", ToolState::Done),
            ran("c", "rm x", ToolState::Failed("no".into())),
            answered("c", &denied),
        ];
        let said = drawn(&mixed, false);
        assert!(
            said.contains("1 denied") && !said.contains("failed"),
            "{said}"
        );
        let allowed = [
            ran("a", "ls", ToolState::Done),
            ran("b", "cat y", ToolState::Done),
            answered("b", &always),
        ];
        assert!(!drawn(&allowed, false).contains(&always));
        assert!(drawn(&allowed, true).contains(&always));
        // Alone, it needs no line above it.
        let one = drawn(&entries[..2], false);
        assert!(
            one.contains("grep -n x") && !one.contains("group|"),
            "{one}"
        );
        // What it printed is shown when it is asked for.
        assert!(one.contains("output|a") && !one.contains("printed by a"));
        let shown = BTreeSet::from(["a".to_string()]);
        let shown = work(&parts(&entries[..2], &[]), 3, false, &look(&shown));
        assert!(serde_json::to_string(&shown)
            .unwrap()
            .contains("printed by a"));
        // What was thought is folded, and does not part what was done.
        let thought = |text: &str, writing| Entry::Thought {
            text: text.into(),
            writing,
        };
        let mut thinking = vec![thought("First.\nThen more", false)];
        assert!(drawn(&thinking, false).contains("First. Then more"));
        thinking.push(entries[0].clone());
        let one = drawn(&thinking, false);
        assert!(
            one.contains("Thought") && one.contains("grep -n x"),
            "{one}"
        );
        thinking.extend([thought("Now this", true), entries[2].clone()]);
        let closed = drawn(&thinking, false);
        assert!(closed.contains("2 commands") && !closed.contains("Now this"));
        assert!(drawn(&thinking, true).contains("Now this"));
        // The tools of the list of what is to do are not drawn here.
        let list = Entry::Tool {
            tool: used("l", "TaskCreate", Value::Null),
            state: ToolState::Done,
            output: String::new(),
            side: false,
        };
        assert!(parts(&[list], &[]).is_empty());
    }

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
        // The last of the last row: what is at the right, after a filling.
        assert_eq!(rows(1000.0), [5]);
        assert_eq!(rows(270.0), [2, 3]);
        assert_eq!(rows(120.0), [1, 1, 1, 2]);
        assert_eq!(one_line("a\n  b", 100.0), "a b");
        assert!(text_width(&one_line(&"word ".repeat(40), 100.0)) <= 110.0);
        assert!(one_line(&"i".repeat(400), 100.0).ends_with('…'));
        // A log pasted: measured as a short text is.
        let log = "some words of a log ".repeat(50_000);
        let start = std::time::Instant::now();
        for _ in 0..100 {
            one_line(&log, 300.0);
        }
        assert!(start.elapsed().as_secs() < 2, "{:?}", start.elapsed());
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
