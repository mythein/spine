//! Interactive `/usage` screen: Today, Last 7 days, All-time, Serving usage,
//! day-by-day bar chart & table, and per-experience breakdown.
//! Degrades calmly on older servers returning HTTP 404/501.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use ratatui::Frame;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::board::{self, Figure};
use super::theme::Theme;
use crate::commands::usage::TokenUsageReport;
use crate::output::{
    format_relative_time, format_short_utc, format_tokens_compact, format_tokens_exact,
};
use crate::update::UpdateBanner;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageAction {
    None,
    Back,
    OpenHome { prefill: Option<char> },
    Reload(u16),
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageState {
    pub days: u16,
    pub report: Option<TokenUsageReport>,
    pub loading: bool,
    pub unsupported: bool,
    pub error: Option<String>,
    pub scroll: usize,
    pub return_to_workspace: bool,
}

impl UsageState {
    pub fn new(days: u16, return_to_workspace: bool) -> Self {
        Self {
            days: days.clamp(1, 90),
            report: None,
            loading: true,
            unsupported: false,
            error: None,
            scroll: 0,
            return_to_workspace,
        }
    }

    pub fn apply_loaded(&mut self, report: TokenUsageReport) {
        self.loading = false;
        self.unsupported = false;
        self.error = None;
        self.days = report.window_days;
        self.report = Some(report);
    }

    pub fn apply_unsupported(&mut self) {
        self.loading = false;
        self.unsupported = true;
        self.error = None;
        self.report = None;
    }

    pub fn apply_error(&mut self, error: String) {
        self.loading = false;
        self.unsupported = false;
        self.error = Some(error);
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> UsageAction {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('q') {
            return UsageAction::Quit;
        }
        if ctrl && key.code == KeyCode::Char('c') {
            return UsageAction::Back;
        }
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => UsageAction::Back,
            KeyCode::Char('r') => {
                self.loading = true;
                self.error = None;
                UsageAction::Reload(self.days)
            }
            KeyCode::Char('7') => self.switch_days(7),
            KeyCode::Char('1') => self.switch_days(14),
            KeyCode::Char('3') => self.switch_days(30),
            KeyCode::Tab => {
                let next = match self.days {
                    7 => 14,
                    14 => 30,
                    _ => 7,
                };
                self.switch_days(next)
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.scroll = self.scroll.saturating_sub(1);
                UsageAction::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.scroll = self.scroll.saturating_add(1);
                UsageAction::None
            }
            KeyCode::Char('/') => UsageAction::OpenHome { prefill: Some('/') },
            _ => UsageAction::None,
        }
    }

    fn switch_days(&mut self, days: u16) -> UsageAction {
        if self.days == days && !self.loading {
            return UsageAction::None;
        }
        self.days = days;
        self.loading = true;
        self.error = None;
        self.scroll = 0;
        UsageAction::Reload(days)
    }
}

fn width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

fn clip(text: &str, room: usize) -> String {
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

pub fn draw(
    frame: &mut Frame,
    state: &UsageState,
    theme: &Theme,
    spinner: &str,
    update_banner: Option<&UpdateBanner>,
) {
    let area = frame.area();
    let pad = Rect {
        x: area.x + 1,
        width: area.width.saturating_sub(2),
        ..area
    };
    let rule_h: u16 = u16::from(pad.height >= 14);
    let [header, top_rule, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(rule_h),
        Constraint::Min(8),
        Constraint::Length(1),
    ])
    .areas(pad);

    draw_header(frame, state, header, theme, spinner, update_banner);
    if rule_h > 0 {
        frame.render_widget(
            Paragraph::new(Line::styled(
                "─".repeat(top_rule.width as usize),
                theme.border(),
            )),
            top_rule,
        );
    }

    if state.unsupported {
        draw_empty_state(
            frame,
            body,
            theme.faint(),
            "Token usage is not available on this server yet",
            "Serving and workspace commands continue to work normally.",
            theme,
        );
    } else if let Some(err) = &state.error {
        draw_empty_state(
            frame,
            body,
            theme.red(),
            "Could not load token usage",
            err,
            theme,
        );
    } else if state.loading && state.report.is_none() {
        draw_empty_state(
            frame,
            body,
            theme.accent(),
            "Token Usage",
            &format!("{spinner} Loading token usage…"),
            theme,
        );
    } else if let Some(report) = &state.report {
        draw_report_body(frame, state, report, body, theme);
    }

    draw_footer(frame, footer, theme);
}

fn draw_header(
    frame: &mut Frame,
    state: &UsageState,
    area: Rect,
    theme: &Theme,
    spinner: &str,
    update_banner: Option<&UpdateBanner>,
) {
    let left = Line::from(vec![
        Span::styled("▪ ", theme.accent()),
        Span::styled("SPINE", theme.bold()),
        Span::styled(format!(" v{}", env!("CARGO_PKG_VERSION")), theme.dim()),
        Span::styled("  │  ", theme.border()),
        Span::styled("TOKEN USAGE", theme.faint()),
    ]);

    let mut right_spans = Vec::new();
    if let Some(banner) = update_banner {
        if area.width >= 76 {
            right_spans.push(Span::styled(
                format!("{}  ·  ", banner.tui_badge()),
                theme.dim(),
            ));
        }
    }
    for (days, label) in [(7u16, "7D"), (14, "14D"), (30, "30D")] {
        let active = state.days == days;
        right_spans.push(Span::styled(
            format!("[ {label} ]"),
            if active {
                theme.accent().add_modifier(Modifier::BOLD)
            } else {
                theme.dim()
            },
        ));
        right_spans.push(Span::raw(" "));
    }
    if state.loading {
        right_spans.push(Span::styled(format!(" {spinner}"), theme.accent()));
    }
    let right = Line::from(right_spans).right_aligned();

    frame.render_widget(Paragraph::new(left), area);
    frame.render_widget(Paragraph::new(right), area);
}

fn draw_empty_state(
    frame: &mut Frame,
    area: Rect,
    mark_style: ratatui::style::Style,
    heading: &str,
    caption: &str,
    theme: &Theme,
) {
    let total_h = 4u16;
    let mut y = area.y + area.height.saturating_sub(total_h) / 2;

    frame.render_widget(
        Paragraph::new(Line::styled("◎", mark_style).centered()),
        Rect {
            x: area.x,
            y,
            width: area.width,
            height: 1,
        },
    );
    y += 2;

    frame.render_widget(
        Paragraph::new(Line::styled(heading.to_string(), theme.bold()).centered()),
        Rect {
            x: area.x,
            y,
            width: area.width,
            height: 1,
        },
    );
    frame.render_widget(
        Paragraph::new(Line::styled(caption.to_string(), theme.faint()).centered()),
        Rect {
            x: area.x,
            y: y + 1,
            width: area.width,
            height: 2,
        },
    );
}

fn draw_report_body(
    frame: &mut Frame,
    state: &UsageState,
    report: &TokenUsageReport,
    area: Rect,
    theme: &Theme,
) {
    let cards_h: u16 = if area.height >= 20 { 5 } else { 4 };
    let exp_h: u16 = if report.by_experience.is_empty() {
        4
    } else {
        ((report.by_experience.len() as u16) + 3).clamp(5, area.height / 3 + 2)
    };
    let [cards_area, daily_area, exp_area] = Layout::vertical([
        Constraint::Length(cards_h),
        Constraint::Min(6),
        Constraint::Length(exp_h),
    ])
    .areas(area);

    draw_summary_cards(frame, report, cards_area, theme);
    draw_daily_panel(frame, state, report, daily_area, theme);
    draw_experience_panel(frame, report, exp_area, theme);
}

fn draw_summary_cards(frame: &mut Frame, report: &TokenUsageReport, area: Rect, theme: &Theme) {
    let t = &report.totals;
    let figures = [
        Figure::new(
            "Today",
            format_tokens_compact(t.today_tokens),
            theme.accent(),
        )
        .note(format!(
            "{} serving, {} reqs",
            format_tokens_compact(t.serving_today_tokens),
            format_tokens_exact(t.serving_requests_today)
        ))
        .days(report.daily.iter().map(|d| d.total_tokens).collect()),
        Figure::new(
            "Last 7 days",
            format_tokens_compact(t.week_tokens),
            theme.ink(),
        )
        .note(format!(
            "{} serving, {} reqs",
            format_tokens_compact(t.serving_week_tokens),
            format_tokens_exact(t.serving_requests_week)
        ))
        .rank(1),
        Figure::new(
            "All time",
            format_tokens_compact(t.all_time_tokens),
            theme.ink(),
        )
        .note(format!(
            "{} training",
            format_tokens_compact(t.training_tokens)
        ))
        .rank(3),
        Figure::new(
            "Serving usage",
            format_tokens_compact(t.serving_tokens),
            theme.green(),
        )
        .note(format!(
            "{} requests",
            format_tokens_exact(t.serving_requests_all_time)
        ))
        .rank(2),
    ];
    board::draw(frame, &figures, area, theme);
}

fn draw_daily_panel(
    frame: &mut Frame,
    state: &UsageState,
    report: &TokenUsageReport,
    area: Rect,
    theme: &Theme,
) {
    let has_other = report
        .daily
        .iter()
        .any(|d| d.total_tokens > d.serving_tokens.saturating_add(d.training_tokens));
    let mut legend_spans = vec![
        Span::styled(" ━━ ", theme.green()),
        Span::styled("serving  ", theme.faint()),
        Span::styled("━━ ", theme.accent()),
        Span::styled("training", theme.faint()),
    ];
    if has_other {
        legend_spans.push(Span::styled("  ━━ ", theme.faint()));
        legend_spans.push(Span::styled("other", theme.faint()));
    }
    legend_spans.push(Span::raw(" "));
    let legend = Line::from(legend_spans).right_aligned();

    let title = format!("Daily Token Usage ({}d)", report.window_days);
    let block = board::panel(&title, false, theme).title_top(legend);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if report.daily.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::styled(" No daily token records yet.", theme.dim())),
            inner,
        );
        return;
    }

    let max_day = report
        .daily
        .iter()
        .map(|d| d.total_tokens)
        .max()
        .unwrap_or(0);
    // 1 leading space + Date (11) + bar + "  Total" (11) + "  Serving" (10) + "  Training" (10) + "  Reqs" (8) + 1 trailing space
    let show_training = inner.width >= 82;
    let show_extra = inner.width >= 74;
    let fixed = if show_training {
        52
    } else if show_extra {
        42
    } else {
        26
    };
    let bar_w = (inner.width as usize).saturating_sub(fixed).clamp(8, 44);

    let mut lines: Vec<Line<'static>> = Vec::with_capacity(report.daily.len() + 1);
    let mut header_spans = vec![
        Span::styled(format!(" {:<11}", "Date"), theme.dim()),
        Span::styled(format!("{:<bar_w$}", "Activity"), theme.dim()),
        Span::styled(format!("  {:>9}", "Total"), theme.dim()),
    ];
    if show_extra {
        header_spans.push(Span::styled(format!("  {:>8}", "Serving"), theme.dim()));
        if show_training {
            header_spans.push(Span::styled(format!("  {:>8}", "Training"), theme.dim()));
        }
        header_spans.push(Span::styled(format!("  {:>6}", "Reqs"), theme.dim()));
    }
    lines.push(Line::from(header_spans));

    // Keep chronological order (oldest -> newest) so trends read naturally downward,
    // with today cleanly highlighted at the bottom.
    let last_idx = report.daily.len().saturating_sub(1);
    for (idx, row) in report.daily.iter().enumerate() {
        let is_today = idx == last_idx;
        let other_tokens = row
            .total_tokens
            .saturating_sub(row.serving_tokens.saturating_add(row.training_tokens));
        let (serv_cols, train_cols, other_cols) = if max_day == 0 || row.total_tokens == 0 {
            (0usize, 0usize, 0usize)
        } else {
            let total_cols = ((row.total_tokens as f64 / max_day as f64) * bar_w as f64)
                .round()
                .clamp(1.0, bar_w as f64) as usize;
            let alloc = |val: u64| -> usize {
                if val == 0 {
                    0
                } else {
                    (((val as f64 / row.total_tokens as f64) * total_cols as f64).round() as usize)
                        .max(1)
                }
            };
            let mut serv = alloc(row.serving_tokens).min(total_cols);
            let mut train = alloc(row.training_tokens).min(total_cols.saturating_sub(serv));
            let mut other = alloc(other_tokens).min(total_cols.saturating_sub(serv + train));
            if serv == 0 && train == 0 && other == 0 {
                if row.serving_tokens > 0 {
                    serv = 1;
                } else if row.training_tokens > 0 {
                    train = 1;
                } else {
                    other = 1;
                }
            }
            (serv, train, other)
        };
        let empty_cols = bar_w.saturating_sub(serv_cols + train_cols + other_cols);

        let date_style = if is_today {
            theme.bold()
        } else {
            theme.faint()
        };
        let mut spans = vec![
            Span::styled(format!(" {:<11}", row.date), date_style),
            Span::styled("━".repeat(serv_cols), theme.green()),
            Span::styled("━".repeat(train_cols), theme.accent()),
            Span::styled("━".repeat(other_cols), theme.faint()),
            Span::styled("─".repeat(empty_cols), theme.track()),
            Span::styled(
                format!("  {:>9}", format_tokens_compact(row.total_tokens)),
                if row.total_tokens > 0 {
                    theme.ink()
                } else {
                    theme.dim()
                },
            ),
        ];
        if show_extra {
            spans.push(Span::styled(
                format!("  {:>8}", format_tokens_compact(row.serving_tokens)),
                if row.serving_tokens > 0 {
                    theme.green()
                } else {
                    theme.dim()
                },
            ));
            if show_training {
                spans.push(Span::styled(
                    format!("  {:>8}", format_tokens_compact(row.training_tokens)),
                    if row.training_tokens > 0 {
                        theme.accent()
                    } else {
                        theme.dim()
                    },
                ));
            }
            spans.push(Span::styled(
                format!("  {:>6}", format_tokens_exact(row.serving_requests)),
                if row.serving_requests > 0 {
                    theme.faint()
                } else {
                    theme.dim()
                },
            ));
        }
        lines.push(Line::from(spans));
    }

    let visible = inner.height as usize;
    let max_scroll = lines.len().saturating_sub(visible);
    // Default scroll keeps latest (today) visible when window is taller than terminal!
    let start = if state.scroll == 0 && lines.len() > visible {
        max_scroll
    } else {
        state.scroll.min(max_scroll)
    };
    let end = (start + visible).min(lines.len());
    frame.render_widget(Paragraph::new(lines[start..end].to_vec()), inner);
}

fn draw_experience_panel(frame: &mut Frame, report: &TokenUsageReport, area: Rect, theme: &Theme) {
    let block = board::panel("By Experience", false, theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if report.by_experience.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::styled(
                " No per-experience token activity recorded yet.",
                theme.dim(),
            ))
            .wrap(Wrap { trim: true }),
            inner,
        );
        return;
    }

    let wide = inner.width >= 76;
    let fixed = if wide { 50 } else { 30 };
    let name_w = (inner.width as usize).saturating_sub(fixed).clamp(12, 36);
    // What is left over shows each one's part of all the tokens listed here: the columns
    // before it take 53 cells beside the name, and the percentage five after the bar.
    let share_w = (inner.width as usize)
        .saturating_sub(53 + name_w + 5 + 1)
        .min(24);
    let shares = wide && share_w >= 8;
    let listed: u64 = report.by_experience.iter().map(|e| e.total_tokens).sum();

    let mut lines: Vec<Line<'static>> = Vec::with_capacity(report.by_experience.len() + 1);
    let mut header = vec![
        Span::styled(format!(" {:<name_w$}", "Experience"), theme.dim()),
        Span::styled(format!("  {:<8}", "Status"), theme.dim()),
        Span::styled(format!("  {:>8}", "Total"), theme.dim()),
    ];
    if wide {
        header.push(Span::styled(format!("  {:>8}", "Serving"), theme.dim()));
        header.push(Span::styled(format!("  {:>6}", "Reqs"), theme.dim()));
        header.push(Span::styled(format!("  {:<12}", "Updated"), theme.dim()));
    }
    if shares {
        header.push(Span::styled("Share", theme.dim()));
    }
    lines.push(Line::from(header));

    for row in report
        .by_experience
        .iter()
        .take(inner.height.saturating_sub(1) as usize)
    {
        let updated = row
            .updated_at
            .as_deref()
            .or(row.last_used_at.as_deref())
            .map(|ts| {
                let rel = format_relative_time(ts);
                let utc = format_short_utc(ts);
                if rel.is_empty() || rel == utc {
                    utc
                } else {
                    rel
                }
            })
            .unwrap_or_else(|| "—".to_string());

        let name = clip(&row.experience_name, name_w);
        let pad_name = name_w.saturating_sub(width(&name));
        let mut spans = vec![
            Span::raw(" "),
            Span::styled(name, theme.ink()),
            Span::raw(" ".repeat(pad_name)),
            Span::raw("  "),
            if row.served {
                Span::styled(format!("{:<8}", "▪ Live"), theme.green())
            } else {
                Span::styled(format!("{:<8}", "○ Idle"), theme.dim())
            },
            Span::styled(
                format!("  {:>8}", format_tokens_compact(row.total_tokens)),
                theme.ink(),
            ),
        ];
        if wide {
            spans.push(Span::styled(
                format!("  {:>8}", format_tokens_compact(row.serving_tokens)),
                if row.serving_tokens > 0 {
                    theme.green()
                } else {
                    theme.dim()
                },
            ));
            spans.push(Span::styled(
                format!("  {:>6}", format_tokens_exact(row.serving_requests)),
                theme.faint(),
            ));
            spans.push(Span::styled(format!("  {updated:<12}"), theme.dim()));
        }
        if shares && listed > 0 {
            let part = row.total_tokens as f64 / listed as f64;
            let filled = (part * share_w as f64).round() as usize;
            let filled = filled.max(usize::from(row.total_tokens > 0)).min(share_w);
            spans.push(Span::styled("━".repeat(filled), theme.accent()));
            spans.push(Span::styled("─".repeat(share_w - filled), theme.track()));
            spans.push(Span::styled(
                format!(" {:>3.0}%", part * 100.0),
                theme.faint(),
            ));
        }
        lines.push(Line::from(spans));
    }

    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_footer(frame: &mut Frame, area: Rect, theme: &Theme) {
    let pairs = [
        ("Window", "7 / 14 / 30 (Tab)"),
        ("Scroll", "↑/↓"),
        ("Refresh", "r"),
        ("Commands", "/"),
        ("Back", "q / Esc"),
        ("Quit", "Ctrl+Q"),
    ];
    let line = board::keys(
        &pairs,
        &["Refresh", "Commands", "Scroll", "Window"],
        area.width as usize,
        theme,
    );
    frame.render_widget(Paragraph::new(line), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use serde_json::json;

    fn render_usage(state: &UsageState, cols: u16, rows: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(cols, rows)).unwrap();
        terminal
            .draw(|frame| draw(frame, state, &Theme::truecolor(), "⠋", None))
            .unwrap();
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..rows {
            for x in 0..cols {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn renders_usage_cards_bars_and_experiences() {
        let mut state = UsageState::new(14, true);
        state.apply_loaded(TokenUsageReport::from_value(&json!({
            "organization_id": "org-1",
            "window_days": 14,
            "totals": {
                "all_time_tokens": 1248500,
                "today_tokens": 84200,
                "week_tokens": 412900,
                "serving_tokens": 318400,
                "serving_today_tokens": 24600,
                "serving_week_tokens": 148200,
                "training_tokens": 930100,
                "training_today_tokens": 59600,
                "training_week_tokens": 264700,
                "serving_requests_all_time": 2340,
                "serving_requests_today": 142,
                "serving_requests_week": 890
            },
            "daily": [
                {
                    "date": "2026-12-17",
                    "total_tokens": 41200,
                    "prompt_tokens": 28400,
                    "completion_tokens": 12800,
                    "serving_tokens": 11500,
                    "training_tokens": 29700,
                    "serving_requests": 64
                },
                {
                    "date": "2026-12-18",
                    "total_tokens": 84200,
                    "prompt_tokens": 52000,
                    "completion_tokens": 32200,
                    "serving_tokens": 24600,
                    "training_tokens": 59600,
                    "serving_requests": 142
                }
            ],
            "by_experience": [
                {
                    "experience_id": "exp-1",
                    "experience_name": "TEKNOFEST AKS Circuit Optimizer",
                    "served": true,
                    "updated_at": "2026-12-18T20:16:21Z",
                    "total_tokens": 182400,
                    "serving_tokens": 64200,
                    "serving_requests": 412,
                    "last_used_at": "2026-12-18T20:16:21Z"
                }
            ]
        })));

        let text = render_usage(&state, 110, 32);
        for want in [
            "TOKEN USAGE",
            "TODAY",
            "84.2k",
            "LAST 7 DAYS",
            "412.9k",
            "ALL TIME",
            "1.25M",
            "SERVING USAGE",
            "318.4k",
            "2,340 requests",
            "DAILY TOKEN USAGE (14D)",
            "Training",
            "59.6k",
            "2026-12-18",
            "BY EXPERIENCE",
            "TEKNOFEST AKS Circuit Optimizer",
            "▪ Live",
        ] {
            assert!(text.contains(want), "missing {want:?}:\n{text}");
        }
    }

    #[test]
    fn daily_table_keeps_other_tokens_out_of_training_column() {
        let mut state = UsageState::new(7, false);
        state.apply_loaded(TokenUsageReport::from_value(&json!({
            "window_days": 7,
            "totals": {
                "all_time_tokens": 10000,
                "today_tokens": 10000,
                "week_tokens": 10000,
                "serving_tokens": 2000,
                "serving_today_tokens": 2000,
                "serving_week_tokens": 2000,
                "training_tokens": 3000,
                "training_today_tokens": 3000,
                "training_week_tokens": 3000,
                "serving_requests_all_time": 4,
                "serving_requests_today": 4,
                "serving_requests_week": 4
            },
            "daily": [
                {
                    "date": "2026-12-19",
                    "total_tokens": 10000,
                    "prompt_tokens": 6000,
                    "completion_tokens": 4000,
                    "serving_tokens": 2000,
                    "training_tokens": 3000,
                    "serving_requests": 4
                }
            ],
            "by_experience": []
        })));
        let text = render_usage(&state, 100, 26);
        assert!(text.contains("Training"), "{text}");
        assert!(text.contains("other"), "{text}");
        assert!(text.contains("3.00k"), "{text}");
        assert!(
            !text.contains("8.00k"),
            "must not lump remainder into training:\n{text}"
        );
    }

    #[test]
    fn degrades_calmly_when_server_returns_unsupported() {
        let mut state = UsageState::new(14, true);
        state.apply_unsupported();
        let text = render_usage(&state, 96, 26);
        assert!(text.contains("not available on this server yet"), "{text}");
        assert!(!text.contains("404"), "{text}");
    }
}
