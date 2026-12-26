//! Drawing: the sign-in screen, and the home screen with its transcript, command list,
//! input box and bars.

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};
use ratatui::Frame;
use serde_json::Value;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::app::{App, ConsentState, Item, Screen, SignIn, Stage, Tone, SIGN_IN_CHOICES};
use super::board::{self, Figure, Rows, Top};
use super::lists::{self, Table};
use super::logo;
use super::palette::COMMANDS;
use super::theme::Theme;
use super::usage;
use super::watch;
use super::workspace;
use crate::commands::format::{finished, percent, stage_label, status_label};
use crate::consent::{CONSENT_CHECKBOX_LABEL, CONSENT_HEADING, DISCLOSURES, LEGAL_POLICY_VERSION};
use crate::opaque::{
    default_summary_for_stage, is_safe_public_text, stage_label as exp_stage_label,
};
use crate::output::cell;

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub fn draw(frame: &mut Frame, app: &App, theme: &Theme) {
    match &app.screen {
        Screen::Consent(state) => consent_screen(frame, app, state, theme),
        Screen::SignIn(state) => sign_in(frame, app, state, theme),
        Screen::Home => home(frame, app, theme),
        Screen::Workspace(state) => workspace::draw(
            frame,
            state,
            theme,
            spinner(app),
            app.update_banner.as_ref(),
        ),
        Screen::Usage(state) => usage::draw(
            frame,
            state,
            theme,
            spinner(app),
            app.update_banner.as_ref(),
        ),
        Screen::Watch(state) => watch::draw(frame, state, theme, spinner(app)),
    }
}

pub(crate) fn spinner_frame(born: std::time::Instant) -> &'static str {
    SPINNER[(born.elapsed().as_millis() / 80) as usize % SPINNER.len()]
}

fn spinner(app: &App) -> &'static str {
    spinner_frame(app.born)
}

pub(super) fn width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

/// `Select ↑/↓ │ Continue Enter`: each name in ink, its key in grey.
fn hints<'a>(pairs: &[(&'a str, &'a str)], theme: &Theme) -> Line<'a> {
    let mut spans = Vec::new();
    for (index, (name, key)) in pairs.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(" │ ", theme.dim()));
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

fn consent_screen(frame: &mut Frame, app: &App, state: &ConsentState, theme: &Theme) {
    let area = frame.area();
    let [body, footer, _] = Layout::vertical([
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(area);

    let card_w = body.width.saturating_sub(4).clamp(40, 88).min(body.width);
    let inner_w = card_w.saturating_sub(6).max(20) as usize;

    let mut content: Vec<Line<'static>> = Vec::new();
    content.push(Line::from(vec![
        Span::styled(CONSENT_HEADING, theme.bold()),
        Span::styled(format!("  ·  v{LEGAL_POLICY_VERSION}"), theme.dim()),
    ]));
    content.push(Line::raw(""));
    for (label, text) in DISCLOSURES {
        let full = format!("{label}: {text}");
        let wrapped = wrap(&full, inner_w.saturating_sub(2));
        for (idx, part) in wrapped.into_iter().enumerate() {
            if idx == 0 {
                let prefix = format!("{label}:");
                if let Some(rest) = part.strip_prefix(&prefix) {
                    content.push(Line::from(vec![
                        Span::styled("• ", theme.accent()),
                        Span::styled(prefix, theme.bold()),
                        Span::styled(rest.to_string(), theme.ink()),
                    ]));
                } else {
                    content.push(Line::from(vec![
                        Span::styled("• ", theme.accent()),
                        Span::styled(part, theme.ink()),
                    ]));
                }
            } else {
                content.push(Line::from(vec![
                    Span::raw("  "),
                    Span::styled(part, theme.ink()),
                ]));
            }
        }
    }
    content.push(Line::raw(""));
    content.push(Line::from(vec![
        Span::styled("Terms of Use     ", theme.dim()),
        Span::styled(app.settings.terms_url(), theme.accent()),
    ]));
    content.push(Line::from(vec![
        Span::styled("Privacy Policy   ", theme.dim()),
        Span::styled(app.settings.privacy_url(), theme.accent()),
    ]));
    content.push(Line::raw(""));

    let box_glyph = if state.checked { "[x]" } else { "[ ]" };
    let box_style = if state.checked {
        theme.green().add_modifier(Modifier::BOLD)
    } else {
        theme.accent().add_modifier(Modifier::BOLD)
    };
    let check_bg = Style::new().bg(theme.selected);
    content.push(
        Line::from(vec![
            Span::styled(format!(" {box_glyph} "), box_style),
            Span::styled(
                CONSENT_CHECKBOX_LABEL,
                if state.checked {
                    theme.bold()
                } else {
                    theme.ink()
                },
            ),
            Span::raw(" "),
        ])
        .style(check_bg),
    );
    content.push(Line::raw(""));

    if state.checked {
        content.push(Line::from(vec![
            Span::styled(
                "▶ Accept & continue ",
                theme.green().add_modifier(Modifier::BOLD),
            ),
            Span::styled("Enter", theme.dim()),
            Span::styled("     ", theme.dim()),
            Span::styled("Decline & exit ", theme.faint()),
            Span::styled("d / q", theme.dim()),
        ]));
    } else {
        content.push(Line::from(vec![
            Span::styled("  Accept & continue ", theme.dim()),
            Span::styled("(check box with Space first)", theme.dim()),
            Span::styled("     ", theme.dim()),
            Span::styled("Decline & exit ", theme.faint()),
            Span::styled("d / q", theme.dim()),
        ]));
    }

    if let Some(error) = &state.error {
        content.push(Line::raw(""));
        for part in wrap(error, inner_w) {
            content.push(Line::styled(part, theme.amber()));
        }
    }

    let card_h = (content.len() as u16 + 4).min(body.height);
    let y = body.y + body.height.saturating_sub(card_h) / 2;
    let card = centred(body, card_w, y, card_h);

    let title = theme.eyebrow(&format!("Spine v{}", app.version), true);
    let block = Block::bordered()
        .border_type(BorderType::Plain)
        .border_style(theme.border())
        .title_top(title);
    let inner = block.inner(card);
    frame.render_widget(block, card);

    let padded = Rect {
        x: inner.x + 2,
        y: inner.y + 1,
        width: inner.width.saturating_sub(4),
        height: inner.height.saturating_sub(2),
    };
    frame.render_widget(Paragraph::new(content), padded);

    let keys = [
        ("Toggle", "Space"),
        ("Accept", "Enter"),
        ("Decline", "d / q"),
        ("Quit", "Ctrl+c"),
    ];
    frame.render_widget(Paragraph::new(hints(&keys, theme)), pad(footer));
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
        .map(|row| Line::styled(*row, theme.accent()).centered())
        .collect();
    if !mark.is_empty() {
        head.push(Line::raw(""));
    }
    head.push(
        Line::from(vec![
            Span::styled("▪ ", theme.accent()),
            Span::styled("SPINE", theme.bold()),
        ])
        .centered(),
    );
    let version_line = match &app.update_banner {
        Some(banner) => format!("v{} · {}", app.version, banner.tui_badge()),
        None => format!("v{}", app.version),
    };
    head.push(Line::styled(version_line, theme.dim()).centered());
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
                    Span::styled("▌ ", theme.accent().add_modifier(Modifier::BOLD))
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
                .border_type(BorderType::Plain)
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
    let [top, rule, main, list_area, input, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(list),
        Constraint::Length(3),
        Constraint::Length(1),
    ])
    .areas(area);

    top_bar(frame, app, pad(top), theme);
    let rule_area = pad(rule);
    frame.render_widget(
        Paragraph::new(Line::styled(
            "─".repeat(rule_area.width as usize),
            theme.border(),
        )),
        rule_area,
    );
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
            let badge = match profile.org_role.as_deref() {
                Some(role)
                    if !role.is_empty() && profile.org_kind.as_deref() == Some("organization") =>
                {
                    format!("[{} · {role}]", profile.organization)
                }
                _ => format!("[{}]", profile.organization),
            };
            spans.push(Span::styled(badge, theme.dim()));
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
pub(super) fn clip(text: &str, room: usize) -> String {
    if width(text) <= room {
        return text.to_string();
    }
    if room == 0 {
        return String::new();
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
pub(super) fn fill(spans: Vec<Span<'static>>, room: usize) -> Vec<Span<'static>> {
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
            Span::styled(error.clone(), theme.amber()),
        ]));
    }
    None
}

/// The welcome card: account summary on the left, shortcuts on the right.
/// It is the first thing in the transcript, so it scrolls away as work comes in.
pub fn welcome_lines(app: &App, room: usize, theme: &Theme) -> Vec<Line<'static>> {
    let card = room.min(92);
    let inner = card.saturating_sub(2);
    let two_col = inner >= 66;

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
            "An always-on learner for your projects and experiences, from the terminal."
                .to_string(),
        ),
    };
    let shortcuts: &[(&str, &str)] = if app.signed_in() {
        &[
            ("Workspace", "/workspace"),
            ("Token usage", "/usage"),
            ("Projects", "/projects"),
            ("Experiences", "/experiences"),
            ("Follow status", "/watch <id>"),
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

    let border = theme.border();
    let tag = format!(" [ SPINE {} ] ", app.version);
    let mut lines = vec![if inner >= width(&tag) + 4 {
        Line::from(vec![
            Span::styled("┌─", border),
            Span::styled(" [ ", theme.dim()),
            Span::styled(format!("SPINE {}", app.version), theme.faint()),
            Span::styled(" ] ", theme.dim()),
            Span::styled(format!("{}┐", "─".repeat(inner - width(&tag) - 1)), border),
        ])
    } else {
        Line::styled(format!("┌{}┐", "─".repeat(inner)), border)
    }];
    let blank = || {
        Line::from(vec![
            Span::styled("│", border),
            Span::raw(" ".repeat(inner)),
            Span::styled("│", border),
        ])
    };

    let greeting = vec![
        vec![Span::styled(
            greeting,
            theme.accent().add_modifier(Modifier::BOLD),
        )],
        vec![Span::styled(
            clip(&under, inner.saturating_sub(4)),
            theme.faint(),
        )],
    ];
    // The line between the two columns meets the figures below it.
    let mut divider = None;
    if two_col {
        let usable = inner.saturating_sub(4 + 5); // "  │  "
        let left_w = (usable * 48 / 100).max(24);
        let right_w = usable.saturating_sub(left_w);
        divider = Some(1 + 2 + left_w + 2);
        let left_top = shortcuts.len().saturating_sub(greeting.len()) / 2;
        for (row, (name, key)) in shortcuts.iter().enumerate() {
            let left = row
                .checked_sub(left_top)
                .and_then(|at| greeting.get(at))
                .cloned()
                .unwrap_or_default();
            let gap = right_w.saturating_sub(width(name) + width(key)).max(1);
            let mut spans = vec![Span::styled("│", border), Span::raw("  ")];
            spans.extend(fill(left, left_w));
            spans.push(Span::styled("  │  ", border));
            spans.extend(fill(
                vec![
                    Span::styled(name.to_string(), theme.ink()),
                    Span::raw(" ".repeat(gap)),
                    Span::styled(key.to_string(), theme.faint()),
                ],
                right_w,
            ));
            spans.push(Span::raw("  "));
            spans.push(Span::styled("│", border));
            lines.push(Line::from(spans));
        }
    } else {
        let text_w = inner.saturating_sub(4);
        let mut text = greeting;
        text.push(Vec::new());
        for (name, key) in shortcuts {
            let gap = text_w.saturating_sub(width(name) + width(key)).max(1);
            text.push(vec![
                Span::styled(name.to_string(), theme.ink()),
                Span::raw(" ".repeat(gap)),
                Span::styled(key.to_string(), theme.faint()),
            ]);
        }
        lines.push(blank());
        for row in text {
            let mut spans = vec![Span::styled("│", border), Span::raw("  ")];
            spans.extend(fill(row, text_w));
            spans.push(Span::raw("  "));
            spans.push(Span::styled("│", border));
            lines.push(Line::from(spans));
        }
        lines.push(blank());
    }

    let figures = board::grid(
        &account_figures(app, theme),
        card,
        Rows::Short,
        Top::Under(divider),
        theme,
    );
    if figures.is_empty() {
        let mut foot: Vec<char> = "─".repeat(inner).chars().collect();
        if let Some(slot) = divider.and_then(|at| foot.get_mut(at - 1)) {
            *slot = '┴';
        }
        let foot: String = foot.into_iter().collect();
        lines.push(Line::styled(format!("└{foot}┘"), border));
    } else {
        lines.extend(figures);
    }
    if let (Some(at), Some(head)) = (divider, lines.first_mut()) {
        join_down(head, at);
    }
    lines
}

/// Opens the top line of a card at `at`, where the line between its columns starts.
fn join_down(head: &mut Line<'static>, at: usize) {
    let mut seen = 0;
    for span in &mut head.spans {
        let marks: Vec<char> = span.content.chars().collect();
        if at < seen + marks.len() {
            if marks[at - seen] == '─' {
                let mut marks = marks;
                marks[at - seen] = '┬';
                span.content = marks.into_iter().collect::<String>().into();
            }
            return;
        }
        seen += marks.len();
    }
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
                    let mut spans = vec![Span::raw("  ")];
                    if *tone == Tone::Out {
                        spans.extend(board::dress(&part, theme).spans);
                    } else {
                        spans.push(Span::styled(part, style));
                    }
                    lines.push(Line::from(spans));
                }
            }
            Item::Follow {
                target_id,
                experience,
                run,
                ended,
                error,
                ..
            } => follow_lines(
                &mut lines,
                target_id,
                experience.as_ref(),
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

#[allow(clippy::too_many_arguments)]
fn follow_lines(
    lines: &mut Vec<Line<'static>>,
    target_id: &str,
    experience: Option<&Value>,
    run: Option<&Value>,
    ended: bool,
    error: Option<&str>,
    room: usize,
    theme: &Theme,
) {
    if let Some(exp) = experience {
        let stage = cell(exp.get("stage"), "setting_up");
        let label = exp_stage_label(&stage);
        let name = cell(exp.get("name"), "");
        let mut title = if name.is_empty() {
            format!("Experience {target_id}")
        } else {
            format!("{name} · {target_id}")
        };
        if let Some(code) = crate::opaque::clean_code_name(exp.get("code_name")) {
            title.push_str(&format!(" · {code}"));
        }
        if let Some(model) =
            crate::opaque::clean_model_code_name(exp.pointer("/serving/model_code_name"))
        {
            title.push_str(&format!(" · model {model}"));
        }
        lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(title, theme.faint()),
        ]));
        let colour = match stage.as_str() {
            "ready" => theme.green(),
            "needs_input" => theme.amber(),
            "error" => theme.red(),
            "paused" | "archived" => theme.faint(),
            _ => theme.accent(),
        };
        lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(
                format!("{} ", board::state_sign(label).unwrap_or('▪')),
                colour,
            ),
            Span::styled(label.to_string(), theme.bold()),
        ]));
        let summary = exp
            .get("summary")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
            .map(String::from)
            .unwrap_or_else(|| default_summary_for_stage(&stage).to_string());
        for part in wrap(&summary, room) {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(part, theme.faint()),
            ]));
        }
        if ended {
            if let Some(err) = error {
                lines.push(Line::from(vec![
                    Span::raw("  "),
                    Span::styled(format!("Stopped following: {err}"), theme.red()),
                ]));
            }
        }
        return;
    }
    let Some(run) = run else {
        if let Some(error) = error {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    format!("Could not follow {target_id}: {error}"),
                    theme.red(),
                ),
            ]));
        } else if ended {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled("Stopped following.", theme.faint()),
            ]));
        } else {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(format!("Reading {target_id}…"), theme.faint()),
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
        format!("Run {target_id}")
    } else {
        format!("{task} · {target_id}")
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
    if let Some(message) = run
        .get("message")
        .and_then(Value::as_str)
        .filter(|m| is_safe_public_text(m, 300, false))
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
                format!("✓ Finished. /experience {target_id} shows the status."),
                theme.green(),
            ),
            ("failed", _) => ("✗ The run failed.".to_string(), theme.red()),
            ("cancelled", _) => ("The run was cancelled.".to_string(), theme.amber()),
            (_, Some(error)) => (format!("Stopped following: {error}"), theme.red()),
            _ if !finished(run) => (
                "Stopped following. Work continues on the server; /watch picks it up again."
                    .to_string(),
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
    for part in wrap("A line without a slash runs as spine itself, for example project list, experience status <id> or decide <id> --state '{}'.", room) {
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
        .border_style(theme.border())
        .title_top(
            Line::from(vec![
                Span::styled(" [ ", theme.dim()),
                Span::styled(format!("{}", found.len()), theme.faint()),
                Span::styled(" ] ", theme.dim()),
            ])
            .right_aligned(),
        );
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
            Span::styled(
                if chosen { " ▌ " } else { "   " },
                if chosen { theme.accent() } else { theme.dim() },
            ),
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
    let label = match &app.update_banner {
        Some(banner) => vec![
            Span::styled(format!(" SPINE {} ", app.version), theme.faint()),
            Span::styled(format!("· {} ", banner.tui_badge()), theme.dim()),
        ],
        None => vec![Span::styled(
            format!(" SPINE {} ", app.version),
            theme.faint(),
        )],
    };
    let block = Block::bordered()
        .border_type(BorderType::Plain)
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
            "Type / for commands, or a spine command such as project list"
        };
        Line::from(vec![
            Span::styled("❯ ", theme.accent().add_modifier(Modifier::BOLD)),
            Span::styled(hint, theme.dim()),
        ])
    } else {
        Line::from(vec![
            Span::styled("❯ ", theme.accent().add_modifier(Modifier::BOLD)),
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
            spans.push(Span::styled("  │  ", theme.dim()));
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

/// The account in figures. What could not be read is left out, never shown as nothing.
fn account_figures(app: &App, theme: &Theme) -> Vec<Figure> {
    let Some(profile) = &app.profile else {
        return Vec::new();
    };
    let tone = |count: usize, some: Style| if count > 0 { some } else { theme.dim() };
    [
        ("Projects", profile.projects, theme.ink(), 3),
        ("Experiences", profile.experiences, theme.ink(), 2),
        ("Live", profile.experiences_live, theme.green(), 0),
        ("Learning", profile.experiences_learning, theme.accent(), 0),
        (
            "Needs input",
            profile.experiences_needs_input,
            theme.amber(),
            0,
        ),
    ]
    .into_iter()
    .filter_map(|(label, count, style, rank)| {
        let count = count?;
        let waits = label == "Needs input" && count > 0;
        let value = if waits {
            format!("◇ {count}")
        } else {
            count.to_string()
        };
        Some(
            Figure::new(label, value, tone(count, style))
                .alert(waits)
                .rank(rank),
        )
    })
    .collect()
}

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
    }
}

/// A list as a card: the count in its frame, a quiet header, then one row each.
fn table_lines(lines: &mut Vec<Line<'static>>, table: &Table, room: usize, theme: &Theme) {
    if table.rows.is_empty() {
        lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(table.title.clone(), theme.faint()),
        ]));
        return;
    }
    // The frame and a space inside it, on both sides.
    let room = room.saturating_sub(4);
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
    let title = format!("[ {} ]", table.title.to_ascii_uppercase());
    let inside = total(&widths).min(room).max(width(&title) + 2);
    let framed = |cells: Vec<Span<'static>>| {
        let mut spans = vec![Span::raw("  "), Span::styled("│ ", theme.border())];
        spans.extend(fill(cells, inside));
        spans.push(Span::styled(" │", theme.border()));
        Line::from(spans)
    };
    let mut top = vec![Span::raw("  ")];
    let rule = "─".repeat(inside.saturating_sub(width(&title) + 1));
    top.extend(board::dress(&format!("┌─ {title} {rule}┐"), theme).spans);
    lines.push(Line::from(top));

    let mut header = Vec::new();
    for (at, name) in table.columns.iter().enumerate() {
        let pad = if at + 1 < widths.len() {
            widths[at] - width(name).min(widths[at]) + GAP
        } else {
            0
        };
        header.push(Span::styled(
            format!(
                "{}{}",
                clip(&name.to_ascii_uppercase(), widths[at]),
                " ".repeat(pad)
            ),
            theme.dim(),
        ));
    }
    lines.push(framed(header));
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(format!("├{}┤", "─".repeat(inside + 2)), theme.border()),
    ]));
    for row in &table.rows {
        let mut spans = Vec::new();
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
                    let sign = board::state_sign(&text).unwrap_or('▪');
                    spans.push(Span::styled(format!("{sign} "), tone_style(*tone, theme)));
                    spans.push(Span::styled(text, theme.ink()));
                    used
                }
            };
            if at + 1 < row.len() {
                spans.push(Span::raw(" ".repeat(w.saturating_sub(used) + GAP)));
            }
        }
        lines.push(framed(spans));
    }
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(format!("└{}┘", "─".repeat(inside + 2)), theme.border()),
    ]));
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
                "SPINE_ACCEPT_TERMS" => Some(LEGAL_POLICY_VERSION.into()),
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
            "SPINE",
            "Choose a sign-in method",
            "▌ Sign in with Cerebellar",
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
        assert!(text.contains(&format!("[ {} ]", COMMANDS.len())));
        assert!(text.contains("▌ /workspace"));
        assert!(text.contains("Follow an experience until it settles"));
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
    fn workspace_screen_renders_projects_experiences_and_composers() {
        use super::super::workspace::{WorkspaceMode, WorkspaceState};
        use serde_json::json;

        let mut app = signed_out();
        let mut ws = WorkspaceState::new();
        ws.apply_loaded(
            vec![json!({
                "project_id": "proj-1",
                "slug": "logistics",
                "name": "Logistics",
                "summary": "Fleet",
                "experience_count": 1
            })],
            vec![json!({
                "experience_id": "exp-1",
                "project_id": "proj-1",
                "name": "Delivery routing",
                "stage": "ready",
                "summary": "Ready and serving live decisions.",
                "served": true
            })],
        );
        app.screen = Screen::Workspace(Box::new(ws.clone()));
        let text = screen(&app, 110, 32);
        for want in [
            "WORKSPACE",
            "Logistics",
            "Delivery routing",
            "SERVING LIVE",
            "Ready and serving live decisions.",
        ] {
            assert!(text.contains(want), "{want:?} missing:\n{text}");
        }

        ws.mode = WorkspaceMode::ComposeUpdate(super::super::app::Input::default());
        app.screen = Screen::Workspace(Box::new(ws));
        let composing = screen(&app, 110, 32);
        assert!(composing.contains("SEND UPDATE"), "{composing}");
    }

    #[test]
    fn consent_screen_renders_disclosures_urls_and_checkbox_at_80x24() {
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
        let mut app = App::new(settings);
        let unchecked = screen(&app, 80, 24);
        for want in [
            "Terms of Use & Privacy Policy",
            LEGAL_POLICY_VERSION,
            "Gemini by Google",
            "Claude by Anthropic",
            "Codex by OpenAI",
            "https://cerebellar.si/terms",
            "https://cerebellar.si/privacy",
            "[ ]",
            "I have read and agree to the Terms of Use and Privacy Policy.",
            "Toggle Space",
            "Accept Enter",
            "Decline d / q",
        ] {
            assert!(unchecked.contains(want), "{want:?} missing:\n{unchecked}");
        }

        app.key(KeyEvent::from(KeyCode::Char(' ')));
        let checked = screen(&app, 114, 32);
        assert!(checked.contains("[x]"), "{checked}");
        assert!(checked.contains("Accept & continue"), "{checked}");
    }
}
