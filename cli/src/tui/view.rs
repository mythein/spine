//! Drawing: the sign-in screen, and the home screen with its transcript, command list,
//! input box and bars.

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};
use ratatui::Frame;
use serde_json::Value;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::app::{App, Item, Screen, SignIn, Stage, Tone, SIGN_IN_CHOICES};
use super::github;
use super::lists::{self, Table};
use super::logo;
use super::palette::COMMANDS;
use super::theme::Theme;
use super::watch;
use crate::commands::run::{finished, percent, stage_label, status_label};
use crate::output::cell;

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub fn draw(frame: &mut Frame, app: &App, theme: &Theme) {
    match &app.screen {
        Screen::SignIn(state) => sign_in(frame, app, state, theme),
        Screen::Home => home(frame, app, theme),
        Screen::Watch(state) => watch::draw(frame, state, theme, spinner(app)),
        Screen::Github(state) => github::draw(frame, state, theme, spinner(app)),
    }
}

pub(crate) fn spinner_frame(born: std::time::Instant) -> &'static str {
    SPINNER[(born.elapsed().as_millis() / 80) as usize % SPINNER.len()]
}

fn spinner(app: &App) -> &'static str {
    spinner_frame(app.born)
}

fn width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

/// `Select ↑/↓ | Continue Enter`: each name in ink, its key in grey.
fn hints<'a>(pairs: &[(&'a str, &'a str)], theme: &Theme) -> Line<'a> {
    let mut spans = Vec::new();
    for (index, (name, key)) in pairs.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(" | ", theme.dim()));
        }
        spans.push(Span::styled(*name, theme.ink()));
        spans.push(Span::raw(" "));
        spans.push(Span::styled(*key, theme.dim()));
    }
    Line::from(spans)
}

/// A rectangle of `w` by `h` in the middle of `area` across, at `y`.
fn centred(area: Rect, w: u16, y: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    Rect {
        x: area.x + (area.width - w) / 2,
        y,
        width: w,
        height: h.min(area.bottom().saturating_sub(y)),
    }
}

fn sign_in(frame: &mut Frame, app: &App, state: &SignIn, theme: &Theme) {
    let area = frame.area();
    let [body, footer, _] = Layout::vertical([
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(area);

    // The mark as large as the window lets it be.
    let mark: &[&str] = if body.height >= 30 {
        logo::LARGE
    } else if body.height >= 22 {
        logo::SMALL
    } else {
        &[]
    };
    let choosing = matches!(state.stage, Stage::Choose);
    let below = if choosing {
        4 + 3 * SIGN_IN_CHOICES.len() as u16
    } else {
        11
    };
    let height = mark.len() as u16 + if mark.is_empty() { 0 } else { 1 } + 2 + below;
    let mut y = body.y + body.height.saturating_sub(height) / 2;

    let mut head: Vec<Line> = mark
        .iter()
        .map(|row| Line::styled(*row, theme.faint()).centered())
        .collect();
    if !mark.is_empty() {
        head.push(Line::raw(""));
    }
    head.push(Line::styled("Spine", theme.bold()).centered());
    head.push(Line::styled(format!("v{}", app.version), theme.dim()).centered());
    head.push(Line::raw(""));
    head.push(
        Line::styled(
            if choosing {
                "Choose a sign-in method"
            } else {
                "Paste your API key"
            },
            theme.faint(),
        )
        .centered(),
    );
    let lines = head.len() as u16;
    frame.render_widget(
        Paragraph::new(head),
        Rect {
            x: body.x,
            y,
            width: body.width,
            height: lines.min(body.bottom().saturating_sub(y)),
        },
    );
    y += lines + 1;

    match &state.stage {
        Stage::Choose => {
            for (index, (name, about)) in SIGN_IN_CHOICES.iter().enumerate() {
                let row = centred(body, 60, y, 2);
                let chosen = index == state.choice;
                let background = if chosen {
                    Style::new().bg(theme.selected)
                } else {
                    Style::new()
                };
                let marker = if chosen {
                    Span::styled("▶ ", theme.bold())
                } else {
                    Span::raw("  ")
                };
                let name = Span::styled(*name, if chosen { theme.bold() } else { theme.ink() });
                let text = vec![
                    Line::from(vec![marker, name]),
                    Line::from(vec![Span::raw("  "), Span::styled(*about, theme.dim())]),
                ];
                frame.render_widget(Paragraph::new(text).style(background), row);
                y += 3;
            }
            let keys = [
                ("Select", "↑/↓"),
                ("Continue", "Enter"),
                ("Continue signed out", "Esc"),
                ("Quit", "Ctrl+q"),
            ];
            frame.render_widget(Paragraph::new(hints(&keys, theme)), pad(footer));
        }
        Stage::Paste {
            opened,
            link,
            error,
            checking,
        } => {
            let say = if *opened {
                "Opened the console in your browser. Create a key there, copy it and paste it here."
            } else {
                "Create a key in the console, copy it and paste it here."
            };
            let mut text = vec![Line::styled(say, theme.faint()).centered()];
            if !*opened {
                text.push(Line::styled(link.clone(), theme.accent()).centered());
            }
            let h = text.len() as u16;
            frame.render_widget(
                Paragraph::new(text),
                Rect {
                    x: body.x,
                    y,
                    width: body.width,
                    height: h,
                },
            );
            y += h + 1;

            let field = centred(body, 52, y, 3);
            let block = Block::bordered()
                .border_type(BorderType::Rounded)
                .border_style(theme.border());
            let inner = block.inner(field);
            frame.render_widget(block, field);
            let dots = "•".repeat(app.secret.text.chars().count());
            let room = inner.width.saturating_sub(2) as usize;
            let shown: String = dots
                .chars()
                .rev()
                .take(room)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            let content = if app.secret.is_empty() {
                Line::from(vec![
                    Span::styled("❯ ", theme.bold()),
                    Span::styled("mth_…", theme.dim()),
                ])
            } else {
                Line::from(vec![
                    Span::styled("❯ ", theme.bold()),
                    Span::styled(shown.clone(), theme.ink()),
                ])
            };
            frame.render_widget(Paragraph::new(content), inner);
            if !*checking {
                frame.set_cursor_position((inner.x + 2 + shown.chars().count() as u16, inner.y));
            }
            y += 4;

            let status = if *checking {
                Some(
                    Line::from(vec![
                        Span::styled(spinner(app), theme.accent()),
                        Span::styled(" Checking the key…", theme.faint()),
                    ])
                    .centered(),
                )
            } else {
                error
                    .as_ref()
                    .map(|error| Line::styled(error.clone(), theme.red()).centered())
            };
            if let Some(status) = status {
                frame.render_widget(
                    Paragraph::new(status).wrap(ratatui::widgets::Wrap { trim: true }),
                    Rect {
                        x: body.x + 2,
                        y,
                        width: body.width.saturating_sub(4),
                        height: 2,
                    },
                );
            }
            let keys = [("Sign in", "Enter"), ("Back", "Esc"), ("Quit", "Ctrl+q")];
            frame.render_widget(Paragraph::new(hints(&keys, theme)), pad(footer));
        }
    }
}

/// The area less two columns each side, as the bars sit.
fn pad(area: Rect) -> Rect {
    Rect {
        x: area.x + 2,
        width: area.width.saturating_sub(4),
        ..area
    }
}

fn home(frame: &mut Frame, app: &App, theme: &Theme) {
    let area = frame.area();
    let found = app.palette();
    let list = if found.is_empty() {
        0
    } else {
        found.len().min(8) as u16 + 1
    };
    let [top, _, main, list_area, input, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(list),
        Constraint::Length(3),
        Constraint::Length(1),
    ])
    .areas(area);

    top_bar(frame, app, pad(top), theme);
    let main = pad(main);
    let (main, busy) = match &app.running {
        Some(_) => {
            let [main, busy] =
                Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(main);
            (main, Some(busy))
        }
        None => (main, None),
    };
    transcript(frame, app, main, theme);
    if let (Some(busy), Some(running)) = (busy, &app.running) {
        let seconds = running.since.elapsed().as_secs();
        let line = Line::from(vec![
            Span::styled(spinner(app), theme.accent()),
            Span::raw(" "),
            Span::styled(running.label.clone(), theme.faint()),
            Span::styled(format!(" · {seconds}s · ctrl+c to stop"), theme.dim()),
        ]);
        frame.render_widget(Paragraph::new(line), busy);
    }
    if list > 0 {
        command_list(frame, app, &found, list_area, theme);
    }
    input_box(frame, app, input, theme);
    footer_bar(frame, app, pad(footer), theme);
}

fn top_bar(frame: &mut Frame, app: &App, area: Rect, theme: &Theme) {
    let right = match &app.profile {
        Some(profile) => {
            let mut spans = Vec::new();
            if let Some(balance) = &profile.balance {
                spans.push(Span::styled(balance.clone(), theme.ink()));
                spans.push(Span::styled(" balance  ", theme.faint()));
            }
            spans.push(Span::styled(
                format!("[{}]", profile.organization),
                theme.dim(),
            ));
            Line::from(spans)
        }
        None if app.signed_in() => Line::styled("[…]", theme.dim()),
        None => Line::styled("[signed out]", theme.dim()),
    };
    // The folder gives way to the account: its start goes first when they would meet.
    let room = (area.width as usize).saturating_sub(right.width() + 2);
    let cwd = if width(&app.cwd) <= room {
        app.cwd.clone()
    } else {
        let tail: String = app
            .cwd
            .chars()
            .rev()
            .take(room.saturating_sub(1))
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        format!("…{tail}")
    };
    frame.render_widget(Paragraph::new(Line::styled(cwd, theme.faint())), area);
    frame.render_widget(Paragraph::new(right.right_aligned()), area);
}

/// `text` cut to `room` cells, with an ellipsis when it was longer.
fn clip(text: &str, room: usize) -> String {
    if width(text) <= room {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w + 1 > room {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push('…');
    out
}

/// Spans padded with spaces to exactly `room` cells (they are cut first if wider).
fn fill(spans: Vec<Span<'static>>, room: usize) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    let mut used = 0;
    for span in spans {
        let left = room.saturating_sub(used);
        if left == 0 {
            break;
        }
        let w = width(&span.content);
        if w <= left {
            used += w;
            out.push(span);
        } else {
            let cut = clip(&span.content, left);
            used += width(&cut);
            out.push(Span::styled(cut, span.style));
        }
    }
    out.push(Span::raw(" ".repeat(room.saturating_sub(used))));
    out
}

/// The line above the card, when there is something to say before anything is typed.
fn notice(app: &App, theme: &Theme) -> Option<Line<'static>> {
    if !app.signed_in() {
        return Some(Line::from(vec![
            Span::styled("● ", theme.amber()),
            Span::styled("Signed out. ", theme.amber()),
            Span::styled("/login signs in; most commands need a key.", theme.faint()),
        ]));
    }
    if let Some(error) = &app.profile_error {
        return Some(Line::from(vec![
            Span::styled("● ", theme.amber()),
            Span::styled(format!("Couldn't reach Spine: {error}"), theme.amber()),
        ]));
    }
    if app.profile.as_ref().and_then(|p| p.training_open) == Some(false) {
        return Some(Line::from(vec![
            Span::styled("● ", theme.accent()),
            Span::styled("Training is coming soon. ", theme.ink()),
            Span::styled(
                "Set up your tasks now; they'll be ready to train the day it opens.",
                theme.faint(),
            ),
        ]));
    }
    None
}

/// The welcome card: the mark on the left, who is signed in and the shortcuts on the right.
/// It is the first thing in the transcript, so it scrolls away as work comes in.
pub fn welcome_lines(app: &App, room: usize, theme: &Theme) -> Vec<Line<'static>> {
    let card = room.min(92);
    let inner = card.saturating_sub(2);
    let show_mark = inner >= 64;
    let (left, gap) = if show_mark { (2 + 16, 4) } else { (2, 0) };
    let text_w = inner.saturating_sub(left + gap + 2);

    let (greeting, under) = match &app.profile {
        Some(profile) => (
            "Welcome back".to_string(),
            format!("{} · {}", profile.email, profile.organization),
        ),
        None if app.signed_in() => (
            "Welcome back".to_string(),
            "Reading your account…".to_string(),
        ),
        None => (
            "Welcome to Spine".to_string(),
            "Train models on your own decisions, from the terminal.".to_string(),
        ),
    };
    let shortcuts: &[(&str, &str)] = if app.signed_in() {
        &[
            ("Tasks", "/tasks"),
            ("Runs", "/runs"),
            ("Follow a run", "/watch <id>"),
            ("Models", "/models"),
            ("GitHub", "/github"),
            ("All commands", "/"),
        ]
    } else {
        &[
            ("Sign in", "/login"),
            ("Docs", "/docs"),
            ("All commands", "/"),
            ("Help", "/help"),
            ("Quit", "ctrl+q"),
        ]
    };
    let mut text: Vec<Vec<Span<'static>>> = vec![
        vec![],
        vec![
            Span::styled("Spine", theme.bold()),
            Span::styled(format!(" {}", app.version), theme.dim()),
        ],
        vec![],
        vec![Span::styled(
            greeting,
            theme.accent().add_modifier(Modifier::BOLD),
        )],
        vec![Span::styled(clip(&under, text_w), theme.faint())],
        summary(app, theme),
        vec![],
    ];
    for (name, key) in shortcuts {
        let gap = text_w.saturating_sub(width(name) + width(key)).max(1);
        text.push(vec![
            Span::styled(name.to_string(), theme.ink()),
            Span::raw(" ".repeat(gap)),
            Span::styled(key.to_string(), theme.faint()),
        ]);
    }

    text.push(vec![]);
    let border = theme.border();
    let mut lines = vec![Line::styled(format!("╭{}╮", "─".repeat(inner)), border)];
    let rows = text
        .len()
        .max(if show_mark { logo::SMALL.len() + 2 } else { 0 });
    let mark_top = (rows - logo::SMALL.len()) / 2;
    for row in 0..rows {
        let mut spans = vec![Span::styled("│", border), Span::raw("  ")];
        if show_mark {
            let mark = row
                .checked_sub(mark_top)
                .and_then(|at| logo::SMALL.get(at))
                .map_or(" ".repeat(16), |line| line.to_string());
            spans.push(Span::styled(mark, theme.faint()));
            spans.push(Span::raw(" ".repeat(gap)));
        }
        spans.extend(fill(text.get(row).cloned().unwrap_or_default(), text_w));
        spans.push(Span::raw("  "));
        spans.push(Span::styled("│", border));
        lines.push(Line::from(spans));
    }
    lines.push(Line::styled(format!("╰{}╯", "─".repeat(inner)), border));
    lines
}

/// Lines of `text` no wider than `room` cells, broken at a space where one is near.
pub fn wrap(text: &str, room: usize) -> Vec<String> {
    let room = room.max(8);
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut used = 0;
    let mut space: Option<(usize, usize)> = None; // byte index and width at the last space
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > room {
            match space.filter(|(_, at)| *at > room / 2) {
                Some((byte, at)) => {
                    let rest = line.split_off(byte + 1);
                    lines.push(line.trim_end().to_string());
                    line = rest;
                    used -= at + 1;
                }
                None => {
                    lines.push(std::mem::take(&mut line));
                    used = 0;
                }
            }
            space = None;
        }
        if c == ' ' {
            space = Some((line.len(), used));
        }
        line.push(c);
        used += w;
    }
    lines.push(line);
    lines
}

fn transcript(frame: &mut Frame, app: &App, area: Rect, theme: &Theme) {
    let lines = transcript_lines(app, area.width as usize, theme);
    let visible = area.height as usize;
    let scroll = app.scroll.min(lines.len().saturating_sub(visible));
    let end = lines.len() - scroll;
    let start = end.saturating_sub(visible);
    frame.render_widget(Paragraph::new(lines[start..end].to_vec()), area);
    if scroll > 0 {
        let more = Line::styled(format!(" {scroll} more lines below · PgDn "), theme.dim())
            .right_aligned();
        frame.render_widget(
            Paragraph::new(more),
            Rect {
                y: area.bottom() - 1,
                height: 1,
                ..area
            },
        );
    }
}

pub fn transcript_lines(app: &App, room: usize, theme: &Theme) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let text_room = room.saturating_sub(2);
    if let Some(notice) = notice(app, theme) {
        lines.push(notice);
        lines.push(Line::raw(""));
    }
    lines.extend(welcome_lines(app, room, theme));
    if !app.items.is_empty() && !matches!(app.items[0], Item::Typed(_)) {
        lines.push(Line::raw(""));
    }
    for item in &app.items {
        match item {
            Item::Typed(text) => {
                if !lines.is_empty() {
                    lines.push(Line::raw(""));
                }
                lines.push(Line::from(vec![
                    Span::styled("❯ ", theme.accent().add_modifier(Modifier::BOLD)),
                    Span::styled(text.clone(), theme.bold()),
                ]));
            }
            Item::Line(tone, text) => {
                let (style, mark) = match tone {
                    Tone::Out => (theme.ink(), ""),
                    Tone::Error => (theme.red(), ""),
                    Tone::Note => (theme.faint(), ""),
                    Tone::Done => (theme.green(), "✓ "),
                };
                for (index, part) in wrap(&format!("{mark}{text}"), text_room)
                    .into_iter()
                    .enumerate()
                {
                    let _ = index;
                    lines.push(Line::from(vec![Span::raw("  "), Span::styled(part, style)]));
                }
            }
            Item::Follow {
                run_id,
                run,
                ended,
                error,
                ..
            } => follow_lines(
                &mut lines,
                run_id,
                run.as_ref(),
                *ended,
                error.as_deref(),
                text_room,
                theme,
            ),
            Item::Help => help_lines(&mut lines, text_room, theme),
            Item::Table(table) => table_lines(&mut lines, table, text_room, theme),
        }
    }
    lines
}

fn follow_lines(
    lines: &mut Vec<Line<'static>>,
    run_id: &str,
    run: Option<&Value>,
    ended: bool,
    error: Option<&str>,
    room: usize,
    theme: &Theme,
) {
    let Some(run) = run else {
        if let Some(error) = error {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(format!("Could not follow the run: {error}"), theme.red()),
            ]));
        } else if ended {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled("Stopped following.", theme.faint()),
            ]));
        } else {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(format!("Reading run {run_id}…"), theme.faint()),
            ]));
        }
        return;
    };
    let status = cell(run.get("status"), "");
    let label = if status == "running" {
        stage_label(&cell(run.get("stage"), "")).to_string()
    } else {
        status_label(&status).to_string()
    };
    let task = cell(run.get("task_name"), "");
    let title = if task.is_empty() {
        format!("Run {run_id}")
    } else {
        format!("{task} · {run_id}")
    };
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(title, theme.faint()),
    ]));

    let pct = percent(run) as usize;
    let bar_w = room.saturating_sub(24).clamp(10, 48);
    let filled = pct * bar_w / 100;
    let colour = match status.as_str() {
        "succeeded" => theme.green(),
        "failed" => theme.red(),
        "cancelled" => theme.amber(),
        _ => theme.accent(),
    };
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(format!("{label:<14} "), theme.bold()),
        Span::styled("━".repeat(filled), colour),
        Span::styled("─".repeat(bar_w - filled), theme.track()),
        Span::styled(format!(" {pct:>3}%"), theme.ink()),
    ]));
    if let Some(summary) = watch::compact_metrics_summary(run) {
        lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(clip(&summary, room), theme.faint()),
        ]));
    }
    if let Some(message) = run
        .get("message")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
    {
        for part in wrap(message, room) {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(part, theme.faint()),
            ]));
        }
    }
    if ended {
        let (text, style) = match (status.as_str(), error) {
            ("succeeded", _) => (
                format!("✓ Finished. /run {run_id} shows the result."),
                theme.green(),
            ),
            ("failed", _) => ("✗ The run failed.".to_string(), theme.red()),
            ("cancelled", _) => ("The run was cancelled.".to_string(), theme.amber()),
            (_, Some(error)) => (format!("Stopped following: {error}"), theme.red()),
            _ if !finished(run) => (
                "Stopped following. The run goes on; /watch picks it up again.".to_string(),
                theme.faint(),
            ),
            _ => (String::new(), theme.faint()),
        };
        if !text.is_empty() {
            lines.push(Line::from(vec![Span::raw("  "), Span::styled(text, style)]));
        }
    }
}

fn help_lines(lines: &mut Vec<Line<'static>>, room: usize, theme: &Theme) {
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled("Commands", theme.bold()),
    ]));
    let column = COMMANDS
        .iter()
        .map(|c| width(c.name) + width(c.args) + 2)
        .max()
        .unwrap_or(0)
        + 2;
    for command in COMMANDS {
        let used = width(command.name)
            + 1
            + if command.args.is_empty() {
                0
            } else {
                width(command.args) + 1
            };
        lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(format!("/{}", command.name), theme.ink()),
            Span::styled(
                if command.args.is_empty() {
                    String::new()
                } else {
                    format!(" {}", command.args)
                },
                theme.dim(),
            ),
            Span::raw(" ".repeat(column.saturating_sub(used))),
            Span::styled(command.about, theme.faint()),
        ]));
    }
    lines.push(Line::raw(""));
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled("Keys", theme.bold()),
    ]));
    for (key, what) in [
        ("Enter", "run the line"),
        ("Tab", "complete a command"),
        ("↑/↓", "move in the list, or through what was typed"),
        ("PgUp/PgDn", "scroll"),
        ("Ctrl+L", "clear the screen"),
        ("Ctrl+C", "stop what runs, or quit"),
        ("Ctrl+Q", "quit"),
    ] {
        lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(format!("{key:<12}"), theme.ink()),
            Span::styled(what, theme.faint()),
        ]));
    }
    lines.push(Line::raw(""));
    for part in wrap("A line without a slash runs as spine itself, for example task list, run info <id> or model use <id>.", room) {
        lines.push(Line::from(vec![Span::raw("  "), Span::styled(part, theme.faint())]));
    }
}

fn command_list(
    frame: &mut Frame,
    app: &App,
    found: &[&'static super::palette::Command],
    area: Rect,
    theme: &Theme,
) {
    let block = Block::new()
        .borders(Borders::TOP)
        .border_style(theme.dim())
        .title_top(Line::styled(format!(" {} ", found.len()), theme.dim()).right_aligned());
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let rows = inner.height as usize;
    let offset = app.choice.saturating_sub(rows.saturating_sub(1));
    let column = (inner.width as usize * 3 / 10).clamp(20, 34);
    for (index, command) in found.iter().enumerate().skip(offset).take(rows) {
        let chosen = index == app.choice;
        let y = inner.y + (index - offset) as u16;
        let row = Rect {
            x: inner.x,
            y,
            width: inner.width,
            height: 1,
        };
        let name = format!("/{}", command.name);
        let used = 2
            + width(&name)
            + if command.args.is_empty() {
                0
            } else {
                width(command.args) + 1
            };
        let line = Line::from(vec![
            Span::styled(if chosen { " ❯ " } else { "   " }, theme.bold()),
            Span::styled(name, if chosen { theme.bold() } else { theme.ink() }),
            Span::styled(
                if command.args.is_empty() {
                    String::new()
                } else {
                    format!(" {}", command.args)
                },
                theme.dim(),
            ),
            Span::raw(" ".repeat(column.saturating_sub(used + 1).max(1))),
            Span::styled(command.about, theme.faint()),
        ]);
        let style = if chosen {
            Style::new().bg(theme.selected)
        } else {
            Style::new()
        };
        frame.render_widget(Paragraph::new(line).style(style), row);
    }
}

fn input_box(frame: &mut Frame, app: &App, area: Rect, theme: &Theme) {
    let area = Rect {
        x: area.x + 1,
        width: area.width.saturating_sub(2),
        ..area
    };
    let mut label = Vec::new();
    match &app.profile {
        Some(profile) => {
            label.push(Span::styled(
                format!(" Spine {} ", app.version),
                theme.faint(),
            ));
            match profile.training_open {
                Some(true) => {
                    label.push(Span::styled("· ", theme.dim()));
                    label.push(Span::styled("training open ", theme.accent()));
                }
                Some(false) => {
                    label.push(Span::styled("· ", theme.dim()));
                    label.push(Span::styled("training soon ", theme.accent()));
                }
                None => {}
            }
        }
        None => label.push(Span::styled(
            format!(" Spine {} ", app.version),
            theme.faint(),
        )),
    }
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.border())
        .title_bottom(Line::from(label).right_aligned());
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let room = inner.width.saturating_sub(3) as usize;
    let before: String = app.input.text.chars().take(app.input.cursor).collect();
    // Keep the cursor in sight: drop characters from the left as the line grows.
    let mut skip = 0;
    while width(&before.chars().skip(skip).collect::<String>()) > room {
        skip += 1;
    }
    let shown: String = app.input.text.chars().skip(skip).collect();
    let content = if app.input.is_empty() {
        let hint = if app.running.is_some() {
            "Ctrl+C stops what runs"
        } else if app.pending.is_some() {
            "y to go ahead, Enter or Esc to keep it"
        } else {
            "Type / for commands, or a spine command such as task list"
        };
        Line::from(vec![
            Span::styled("❯ ", theme.bold()),
            Span::styled(hint, theme.dim()),
        ])
    } else {
        Line::from(vec![
            Span::styled("❯ ", theme.bold()),
            Span::styled(shown, theme.ink()),
        ])
    };
    frame.render_widget(
        Paragraph::new(content),
        Rect {
            width: inner.width.saturating_sub(1),
            ..inner
        },
    );
    let x = inner.x + 2 + width(&before.chars().skip(skip).collect::<String>()) as u16;
    frame.set_cursor_position((x.min(inner.right().saturating_sub(1)), inner.y));
}

fn footer_bar(frame: &mut Frame, app: &App, area: Rect, theme: &Theme) {
    let who = match &app.profile {
        Some(profile) => format!("[{}]", profile.email),
        None if app.signed_in() => "[signed in]".to_string(),
        None => "[signed out]".to_string(),
    };
    let keys: &[(&str, &str)] = &[
        ("Enter", "run"),
        ("Tab", "complete"),
        ("↑/↓", "history"),
        ("Ctrl+L", "clear"),
        ("Ctrl+Q", "quit"),
    ];
    // As many keys as fit beside the account, kept in order; in a narrow window the
    // history and clear keys give way before quit does.
    let room = (area.width as usize).saturating_sub(width(&who) + 2);
    let cost = |&(key, what): &(&str, &str)| width(key) + 1 + width(what);
    let mut shown = vec![true; keys.len()];
    for drop in [2, 3, 1] {
        let used: usize = keys
            .iter()
            .zip(&shown)
            .filter(|(_, on)| **on)
            .map(|(k, _)| cost(k) + 5)
            .sum::<usize>()
            .saturating_sub(5);
        if used <= room {
            break;
        }
        shown[drop] = false;
    }
    let mut spans = Vec::new();
    for ((key, what), _) in keys.iter().zip(&shown).filter(|(_, on)| **on) {
        if !spans.is_empty() {
            spans.push(Span::styled("  |  ", theme.dim()));
        }
        spans.push(Span::styled(*key, theme.bold()));
        spans.push(Span::styled(format!(":{what}"), theme.faint()));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
    frame.render_widget(
        Paragraph::new(Line::styled(who, theme.dim()).right_aligned()),
        area,
    );
}

/// `3 tasks · 1 run under way · 1 model served`, when the account could be read.
fn summary(app: &App, theme: &Theme) -> Vec<Span<'static>> {
    let Some(profile) = &app.profile else {
        return Vec::new();
    };
    let mut spans = Vec::new();
    let parts = [
        (profile.tasks, "task", "tasks"),
        (profile.runs_under_way, "run under way", "runs under way"),
        (profile.models_served, "model served", "models served"),
    ];
    for (count, one, many) in parts {
        let Some(count) = count else { continue };
        if !spans.is_empty() {
            spans.push(Span::styled(" · ", theme.dim()));
        }
        spans.push(Span::styled(count.to_string(), theme.ink()));
        spans.push(Span::styled(
            format!(" {}", if count == 1 { one } else { many }),
            theme.faint(),
        ));
    }
    if let Some(org) = &profile.github_org {
        if !spans.is_empty() {
            spans.push(Span::styled(" · ", theme.dim()));
        }
        spans.push(Span::styled(format!("GitHub @{org}"), theme.green()));
        spans.push(Span::styled(
            format!(" ({} selected)", profile.github_selected_repos),
            theme.faint(),
        ));
    }
    spans
}

const BAR: usize = 18;

fn tone_style(tone: lists::Tone, theme: &Theme) -> Style {
    match tone {
        lists::Tone::Plain => theme.ink(),
        lists::Tone::Quiet => theme.faint(),
        lists::Tone::Good => theme.green(),
        lists::Tone::Bad => theme.red(),
        lists::Tone::Warn => theme.amber(),
        lists::Tone::Busy => theme.accent(),
    }
}

fn cell_width(cell: &lists::Cell) -> usize {
    match cell {
        lists::Cell::Text(text, _) => width(text),
        lists::Cell::Status(text, _) => 2 + width(text),
        lists::Cell::Bar(..) => BAR + 5,
    }
}

/// A list as aligned columns: the count, a quiet header, then one row each.
fn table_lines(lines: &mut Vec<Line<'static>>, table: &Table, room: usize, theme: &Theme) {
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(table.title.clone(), theme.faint()),
    ]));
    if table.rows.is_empty() {
        return;
    }
    lines.push(Line::raw(""));
    const GAP: usize = 3;
    let mut widths: Vec<usize> = table
        .columns
        .iter()
        .enumerate()
        .map(|(at, name)| {
            table
                .rows
                .iter()
                .map(|row| cell_width(&row[at]))
                .max()
                .unwrap_or(0)
                .max(width(name))
        })
        .collect();
    // Too wide: the widest text column gives way first.
    let total = |w: &[usize]| w.iter().sum::<usize>() + GAP * (w.len().saturating_sub(1));
    while total(&widths) > room {
        let shrinkable = (0..widths.len())
            .filter(|&at| {
                table
                    .rows
                    .iter()
                    .all(|row| matches!(row[at], lists::Cell::Text(..)))
                    && widths[at] > 6
            })
            .max_by_key(|&at| widths[at]);
        match shrinkable {
            Some(at) => widths[at] -= 1,
            None => break,
        }
    }
    let mut header = vec![Span::raw("  ")];
    for (at, name) in table.columns.iter().enumerate() {
        let pad = if at + 1 < widths.len() {
            widths[at] - width(name).min(widths[at]) + GAP
        } else {
            0
        };
        header.push(Span::styled(
            format!("{}{}", clip(name, widths[at]), " ".repeat(pad)),
            theme.dim(),
        ));
    }
    lines.push(Line::from(header));
    for row in &table.rows {
        let mut spans = vec![Span::raw("  ")];
        for (at, cell) in row.iter().enumerate() {
            let w = widths[at];
            let used = match cell {
                lists::Cell::Text(text, tone) => {
                    let text = clip(text, w);
                    let used = width(&text);
                    spans.push(Span::styled(text, tone_style(*tone, theme)));
                    used
                }
                lists::Cell::Status(text, tone) => {
                    let text = clip(text, w.saturating_sub(2));
                    let used = 2 + width(&text);
                    spans.push(Span::styled("● ", tone_style(*tone, theme)));
                    spans.push(Span::styled(text, theme.ink()));
                    used
                }
                lists::Cell::Bar(percent, tone) => {
                    let percent = (*percent).min(100) as usize;
                    let filled = percent * BAR / 100;
                    spans.push(Span::styled("━".repeat(filled), tone_style(*tone, theme)));
                    spans.push(Span::styled("─".repeat(BAR - filled), theme.track()));
                    spans.push(Span::styled(format!(" {percent:>3}%"), theme.faint()));
                    BAR + 5
                }
            };
            if at + 1 < row.len() {
                spans.push(Span::raw(" ".repeat(w.saturating_sub(used) + GAP)));
            }
        }
        lines.push(Line::from(spans));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Settings;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::{KeyCode, KeyEvent};
    use ratatui::Terminal;

    /// An app with no credential, talking to nothing.
    fn signed_out() -> App {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("credentials.json");
        let settings = Settings::from_lookup(
            |name| match name {
                "SPINE_CREDENTIALS_FILE" => Some(file.display().to_string()),
                "SPINE_BASE_URL" => Some("http://127.0.0.1:9".into()),
                _ => None,
            },
            None,
        );
        std::mem::forget(dir);
        App::new(settings)
    }

    /// The screen as text, one line per row, at `cols` by `rows`.
    fn screen(app: &App, cols: u16, rows: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(cols, rows)).unwrap();
        terminal
            .draw(|frame| draw(frame, app, &Theme::indexed()))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let mut text = String::new();
        for y in 0..rows {
            for x in 0..cols {
                text.push_str(buffer[(x, y)].symbol());
            }
            text.push('\n');
        }
        text
    }

    #[test]
    fn the_sign_in_screen_offers_both_ways_and_says_the_keys() {
        let app = signed_out();
        let text = screen(&app, 110, 40);
        for want in [
            "Spine",
            "Choose a sign-in method",
            "▶ Sign in with Mythein",
            "Paste an API key",
            "Continue signed out Esc",
            "Quit Ctrl+q",
        ] {
            assert!(text.contains(want), "{want:?} is missing:\n{text}");
        }
        // The large mark only where there is room for it.
        assert!(text.contains(logo::LARGE[5].trim()));
        assert!(!screen(&app, 110, 20).contains(logo::LARGE[5].trim()));
    }

    #[test]
    fn a_pasted_key_shows_as_dots() {
        let mut app = signed_out();
        app.key(KeyEvent::from(KeyCode::Down));
        app.key(KeyEvent::from(KeyCode::Enter));
        app.paste("mth_secret_key");
        let text = screen(&app, 110, 40);
        assert!(text.contains("Paste your API key"));
        assert!(text.contains(&"•".repeat(14)));
        assert!(!text.contains("mth_secret_key"));
    }

    #[test]
    fn home_signed_out_greets_and_lists_what_to_do() {
        let mut app = signed_out();
        app.key(KeyEvent::from(KeyCode::Esc));
        let text = screen(&app, 110, 40);
        for want in [
            "Signed out.",
            "Welcome to Spine",
            "/login",
            "[signed out]",
            "Type / for commands",
        ] {
            assert!(text.contains(want), "{want:?} is missing:\n{text}");
        }
        // Narrow, the card drops the mark and still fits.
        let narrow = screen(&app, 60, 30);
        assert!(narrow.contains("Welcome to Spine"));
        assert!(!narrow.contains(logo::SMALL[3].trim()));
    }

    #[test]
    fn the_bars_fit_a_narrow_window() {
        let mut app = signed_out();
        app.key(KeyEvent::from(KeyCode::Esc));
        app.cwd = "~/a/very/long/folder/name/that/goes/on/and/on/for/a/while/spine".into();
        let text = screen(&app, 60, 24);
        let lines: Vec<&str> = text.lines().collect();
        assert!(
            lines[0].contains("…") && lines[0].trim_end().ends_with("[signed out]"),
            "{}",
            lines[0]
        );
        let footer = lines[23];
        assert!(
            footer.trim_end().ends_with("[signed out]") && footer.contains("Enter:run"),
            "{footer}"
        );
        assert!(
            !footer.contains("quit[") && !footer.contains("clear["),
            "{footer}"
        );
    }

    #[test]
    fn typing_a_slash_lists_the_commands_with_a_count() {
        let mut app = signed_out();
        app.key(KeyEvent::from(KeyCode::Esc));
        app.key(KeyEvent::from(KeyCode::Char('/')));
        let text = screen(&app, 110, 40);
        assert!(text.contains(&format!(" {} ", COMMANDS.len())));
        assert!(text.contains("❯ /tasks"));
        assert!(text.contains("Follow a run until it ends"));
    }

    #[test]
    fn long_text_breaks_at_spaces_and_long_words_anywhere() {
        assert_eq!(wrap("one two three four", 9), ["one two", "three", "four"]);
        assert_eq!(wrap("abcdefghijkl", 8), ["abcdefgh", "ijkl"]);
        assert_eq!(wrap("", 10), [""]);
        // Wide characters count two cells.
        assert_eq!(wrap("日本語日本語", 8), ["日本語日", "本語"]);
    }

    #[test]
    fn github_screen_renders_connected_org_chips_repos_and_modals() {
        use super::super::github::{ConnectFlow, GithubMode, GithubState};
        use crate::commands::github::{
            GitHubInstallation, GitHubRepository, GitHubStatus, ReposList, BOT_LOGIN,
        };
        use std::time::Instant;

        let mut app = signed_out();
        let inst = GitHubInstallation {
            installation_id: 1001,
            account_id: 5001,
            account_login: "warpdotdev".into(),
            account_type: "Organization".into(),
            account_avatar_url: None,
            manage_url: "https://github.com/organizations/warpdotdev/settings/installations/1001"
                .into(),
            repository_selection: "selected".into(),
            permissions: Default::default(),
            suspended_at: None,
            is_active: true,
            repo_count: 2,
            selected_repo_count: 1,
            created_at: "2026-12-17T10:00:00Z".into(),
            updated_at: "2026-12-17T10:00:00Z".into(),
        };
        let repos = vec![
            GitHubRepository {
                repo_id: 101,
                installation_id: 1001,
                full_name: "warpdotdev/docs".into(),
                name: "docs".into(),
                owner_login: "warpdotdev".into(),
                default_branch: "main".into(),
                private: false,
                archived: false,
                html_url: "https://github.com/warpdotdev/docs".into(),
                is_selected: true,
                synced_at: "2026-12-17T10:00:00Z".into(),
            },
            GitHubRepository {
                repo_id: 102,
                installation_id: 1001,
                full_name: "warpdotdev/docs-internal".into(),
                name: "docs-internal".into(),
                owner_login: "warpdotdev".into(),
                default_branch: "main".into(),
                private: true,
                archived: false,
                html_url: "https://github.com/warpdotdev/docs-internal".into(),
                is_selected: false,
                synced_at: "2026-12-17T10:00:00Z".into(),
            },
        ];
        let mut gh = GithubState::new();
        gh.apply_loaded(
            GitHubStatus {
                configured: true,
                connected: true,
                app_slug: "mythein".into(),
                bot_login: BOT_LOGIN.into(),
                bot_id: 370_317_400,
                bot_email: "370317400+mythein[bot]@users.noreply.github.com".into(),
                coauthor_trailer: "".into(),
                install_url: "https://github.com/apps/mythein/installations/new".into(),
                installations: vec![inst.clone()],
                active_installation_id: Some(1001),
                selected_repo_count: 1,
                selected_repos: vec![repos[0].clone()],
            },
            Some(ReposList {
                installation: inst,
                manage_url: "https://github.com/organizations/warpdotdev/settings/installations/1001"
                    .into(),
                repos,
                total_count: 2,
                selected_count: 1,
                synced_at: None,
            }),
            None,
        );
        gh.connecting = Some(ConnectFlow {
            job: 1,
            install_url: Some("https://github.com/apps/mythein/installations/new?state=abc".into()),
            opened: false,
            started: Instant::now(),
        });
        app.screen = Screen::Github(Box::new(gh.clone()));
        let text = screen(&app, 110, 32);
        for want in [
            "GitHub",
            "Connected",
            "mythein[bot]",
            "@warpdotdev",
            "[✓ docs]",
            "warpdotdev/docs-internal",
            "Connecting GitHub",
        ] {
            assert!(text.contains(want), "{want:?} missing:\n{text}");
        }

        // Org picker modal & disconnect modal both draw cleanly.
        gh.mode = GithubMode::PickOrg { cursor: 0 };
        app.screen = Screen::Github(Box::new(gh.clone()));
        let picker = screen(&app, 100, 28);
        assert!(picker.contains("Switch GitHub Organization"), "{picker}");
        assert!(
            picker.contains("Install Mythein App to another organization"),
            "{picker}"
        );

        gh.mode = GithubMode::ConfirmDisconnect;
        app.screen = Screen::Github(Box::new(gh));
        let confirm = screen(&app, 100, 28);
        assert!(
            confirm.contains("Disconnect 'warpdotdev' from Mythein?"),
            "{confirm}"
        );
    }
}
