//! The full-screen opaque status watch view for `spine run watch` and TUI `/watch <id>`.
//!
//! Shows plain-language progress only: stage pill, coarse progress bar (when available),
//! status sentence, clarifying questions when input is needed, and recent activity/updates.
//! Never displays raw iteration counts, rounds, episodes, checkpoints, throughput, scores,
//! Braille curves, or engine internals.

use std::time::Instant;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Wrap};
use ratatui::Frame;
use serde_json::Value;
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};

use super::theme::Theme;
use crate::commands::format::{
    finished, percent, sanitize_run, stage_label as run_stage_label, status_label,
};
use crate::opaque::{
    default_summary_for_stage, is_safe_public_text, sanitize_experience_status,
    sanitize_experience_update_item, sanitize_text, stage_label as exp_stage_label,
};
use crate::output::cell;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchAction {
    None,
    Detach,
    Quit,
    RequestCancel,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WatchState {
    pub job: u64,
    pub target_id: String,
    pub standalone: bool,
    pub experience: Option<Value>,
    pub updates: Vec<Value>,
    pub run: Option<Value>,
    pub ended: bool,
    pub error: Option<String>,
    pub cancel_pending: bool,
    pub confirm_cancel: bool,
    pub notice: Option<String>,
    pub started: Instant,
}

impl WatchState {
    pub fn new(job: u64, target_id: String, standalone: bool) -> Self {
        Self {
            job,
            target_id,
            standalone,
            experience: None,
            updates: Vec::new(),
            run: None,
            ended: false,
            error: None,
            cancel_pending: false,
            confirm_cancel: false,
            notice: None,
            started: Instant::now(),
        }
    }

    pub fn update_experience(&mut self, status: Value, updates: Option<Vec<Value>>) {
        let clean = sanitize_experience_status(&status);
        if let Some(items) = updates {
            self.updates = items.iter().map(sanitize_experience_update_item).collect();
        }
        self.experience = Some(clean);
        self.run = None;
        self.error = None;
        if self.is_finished() {
            self.cancel_pending = false;
            self.confirm_cancel = false;
        }
    }

    pub fn update_run(&mut self, run: Value) {
        let clean = sanitize_run(&run);
        self.run = Some(clean);
        self.experience = None;
        self.error = None;
        if self.is_finished() {
            self.cancel_pending = false;
            self.confirm_cancel = false;
        }
    }

    pub fn is_experience(&self) -> bool {
        self.experience.is_some()
    }

    pub fn is_finished(&self) -> bool {
        if let Some(exp) = &self.experience {
            return matches!(
                exp.get("stage").and_then(Value::as_str),
                Some("ready" | "needs_input" | "paused" | "archived" | "error")
            );
        }
        self.run.as_ref().is_some_and(finished)
    }

    pub fn can_cancel(&self) -> bool {
        !self.ended && !self.is_finished() && !self.cancel_pending
    }

    pub fn apply_cancel_ok(&mut self, value: Value) {
        self.cancel_pending = false;
        self.confirm_cancel = false;
        if self.is_experience() || value.get("experience_id").is_some() {
            self.update_experience(value, None);
            self.notice = Some("Experience paused.".into());
        } else {
            self.update_run(value);
            self.notice = Some("Cancellation requested.".into());
        }
    }

    pub fn apply_cancel_err(&mut self, err: String) {
        self.cancel_pending = false;
        self.confirm_cancel = false;
        self.notice = Some(format!("Could not stop: {err}"));
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> WatchAction {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('q') {
            return WatchAction::Quit;
        }
        if self.confirm_cancel {
            match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    self.confirm_cancel = false;
                    self.cancel_pending = true;
                    self.notice = Some(if self.is_experience() {
                        "Pausing experience…".into()
                    } else {
                        "Requesting cancellation…".into()
                    });
                    return WatchAction::RequestCancel;
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    self.confirm_cancel = false;
                    self.notice = None;
                }
                _ => {}
            }
            return WatchAction::None;
        }
        match key.code {
            KeyCode::Char('c') if ctrl => WatchAction::Detach,
            KeyCode::Char('q') | KeyCode::Esc => WatchAction::Detach,
            KeyCode::Char('c') | KeyCode::Char('p') if self.can_cancel() => {
                self.confirm_cancel = true;
                WatchAction::None
            }
            _ => WatchAction::None,
        }
    }
}

fn short_time(raw: &str) -> String {
    match OffsetDateTime::parse(raw, &Rfc3339) {
        Ok(at) => {
            let at = at.to_offset(UtcOffset::UTC);
            let month = at.month().to_string();
            format!(
                "{} {} {:02}:{:02}",
                at.day(),
                &month[..3],
                at.hour(),
                at.minute()
            )
        }
        Err(_) => raw.to_string(),
    }
}

fn format_elapsed(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

pub fn draw(frame: &mut Frame, state: &WatchState, theme: &Theme, spinner: &str) {
    let area = frame.area();
    let pad = Rect {
        x: area.x + 2,
        width: area.width.saturating_sub(4),
        ..area
    };
    let [header, _, summary_area, _, body_area, notice_area, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(9),
        Constraint::Length(1),
        Constraint::Min(5),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(pad);

    draw_header(frame, state, header, theme);
    draw_status_card(frame, state, summary_area, theme, spinner);
    draw_body(frame, state, body_area, theme);
    draw_notice(frame, state, notice_area, theme);
    draw_footer(frame, state, footer, theme);
}

fn draw_header(frame: &mut Frame, state: &WatchState, area: Rect, theme: &Theme) {
    let title = if let Some(exp) = &state.experience {
        let name = cell(exp.get("name"), "");
        if name.is_empty() {
            format!("Experience {}", state.target_id)
        } else {
            format!("{name} · {}", state.target_id)
        }
    } else if let Some(run) = &state.run {
        let task = cell(run.get("task_name"), "");
        if task.is_empty() {
            format!("Run {}", state.target_id)
        } else {
            format!("{task} · {}", state.target_id)
        }
    } else {
        format!("Watching {}", state.target_id)
    };
    let left = Line::from(vec![
        Span::styled("Spine ", theme.bold()),
        Span::styled("· ", theme.dim()),
        Span::styled(title, theme.ink()),
    ]);
    let right = Line::styled(
        format!(
            "elapsed {}",
            format_elapsed(state.started.elapsed().as_secs())
        ),
        theme.dim(),
    )
    .right_aligned();
    frame.render_widget(Paragraph::new(left), area);
    frame.render_widget(Paragraph::new(right), area);
}

fn draw_status_card(
    frame: &mut Frame,
    state: &WatchState,
    area: Rect,
    theme: &Theme,
    spinner: &str,
) {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.border())
        .title(Span::styled(" Status ", theme.faint()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines: Vec<Line<'static>> = Vec::new();
    if let Some(exp) = &state.experience {
        let stage = cell(exp.get("stage"), "setting_up");
        let label = exp_stage_label(&stage);
        let active = matches!(stage.as_str(), "setting_up" | "training" | "updating");
        let pill_style = match stage.as_str() {
            "ready" => theme.green(),
            "needs_input" => theme.amber(),
            "error" => theme.red(),
            "paused" | "archived" => theme.faint(),
            _ => theme.accent(),
        };
        let mut head = vec![
            Span::styled(
                if active && !state.ended {
                    format!("{spinner} ")
                } else {
                    "● ".to_string()
                },
                pill_style,
            ),
            Span::styled(label.to_string(), pill_style.add_modifier(Modifier::BOLD)),
        ];
        if exp
            .pointer("/serving/live")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            head.push(Span::styled("   ", theme.dim()));
            head.push(Span::styled("● Serving live", theme.green()));
        }
        lines.push(Line::from(head));

        if let Some(pct) = exp.get("progress_percent").and_then(Value::as_u64) {
            let pct = pct.min(100) as usize;
            let bar_w = (inner.width as usize).saturating_sub(10).clamp(10, 44);
            let filled = pct * bar_w / 100;
            lines.push(Line::from(vec![
                Span::styled("━".repeat(filled), pill_style),
                Span::styled("─".repeat(bar_w - filled), theme.track()),
                Span::styled(format!(" {pct:>3}%"), theme.ink()),
            ]));
        }

        let summary = exp
            .get("summary")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| default_summary_for_stage(&stage).to_string());
        lines.push(Line::raw(""));
        lines.push(Line::styled(summary, theme.ink()));

        if let Some(headline) = exp
            .pointer("/improvement/headline")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            lines.push(Line::from(vec![
                Span::styled("Result: ", theme.faint()),
                Span::styled(headline.to_string(), theme.green()),
            ]));
        }
    } else if let Some(run) = &state.run {
        let status = cell(run.get("status"), "queued");
        let label = if status == "running" {
            run_stage_label(&cell(run.get("stage"), "")).to_string()
        } else {
            status_label(&status).to_string()
        };
        let active = !finished(run) && !state.ended;
        let pill_style = match status.as_str() {
            "succeeded" => theme.green(),
            "failed" => theme.red(),
            "cancelled" => theme.amber(),
            _ => theme.accent(),
        };
        lines.push(Line::from(vec![
            Span::styled(
                if active {
                    format!("{spinner} ")
                } else {
                    "● ".to_string()
                },
                pill_style,
            ),
            Span::styled(label, pill_style.add_modifier(Modifier::BOLD)),
        ]));
        let pct = percent(run) as usize;
        let bar_w = (inner.width as usize).saturating_sub(10).clamp(10, 44);
        let filled = pct * bar_w / 100;
        lines.push(Line::from(vec![
            Span::styled("━".repeat(filled), pill_style),
            Span::styled("─".repeat(bar_w - filled), theme.track()),
            Span::styled(format!(" {pct:>3}%"), theme.ink()),
        ]));
        let fallback = match status.as_str() {
            "succeeded" => "Finished. Your model is ready.",
            "failed" => "This run could not finish.",
            "cancelled" => "This run was cancelled.",
            _ => "Training is under way.",
        };
        let message = sanitize_text(
            run.get("message").and_then(Value::as_str),
            fallback,
            300,
            false,
        );
        lines.push(Line::raw(""));
        lines.push(Line::styled(message, theme.ink()));
    } else if let Some(err) = &state.error {
        lines.push(Line::styled(
            format!("Could not read status: {err}"),
            theme.red(),
        ));
    } else {
        lines.push(Line::from(vec![
            Span::styled(format!("{spinner} "), theme.accent()),
            Span::styled("Reading status…", theme.faint()),
        ]));
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
}

fn draw_body(frame: &mut Frame, state: &WatchState, area: Rect, theme: &Theme) {
    let questions = clarifying_questions(state);
    if !questions.is_empty() && area.height >= 10 {
        let q_height = (questions.len() as u16 + 4).min(area.height / 2);
        let [q_area, _, journal_area] = Layout::vertical([
            Constraint::Length(q_height),
            Constraint::Length(1),
            Constraint::Min(3),
        ])
        .areas(area);
        draw_questions(frame, state, &questions, q_area, theme);
        draw_journal(frame, state, journal_area, theme);
    } else if !questions.is_empty() {
        draw_questions(frame, state, &questions, area, theme);
    } else {
        draw_journal(frame, state, area, theme);
    }
}

fn clarifying_questions(state: &WatchState) -> Vec<String> {
    if let Some(exp) = &state.experience {
        if let Some(items) = exp.get("questions").and_then(Value::as_array) {
            let out: Vec<String> = items
                .iter()
                .filter_map(|q| {
                    q.get("question")
                        .and_then(Value::as_str)
                        .or_else(|| q.as_str())
                        .filter(|s| is_safe_public_text(s, 300, false))
                        .map(String::from)
                })
                .collect();
            if !out.is_empty() {
                return out;
            }
        }
    }
    if let Some(run) = &state.run {
        if let Some(items) = run.pointer("/result/questions").and_then(Value::as_array) {
            return items
                .iter()
                .filter_map(Value::as_str)
                .filter(|s| is_safe_public_text(s, 300, false))
                .map(String::from)
                .collect();
        }
    }
    Vec::new()
}

fn draw_questions(
    frame: &mut Frame,
    state: &WatchState,
    questions: &[String],
    area: Rect,
    theme: &Theme,
) {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.amber())
        .title(Span::styled(" Needs your input ", theme.amber()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines: Vec<Line<'static>> = questions
        .iter()
        .enumerate()
        .map(|(i, q)| {
            Line::from(vec![
                Span::styled(format!("{}. ", i + 1), theme.amber()),
                Span::styled(q.clone(), theme.ink()),
            ])
        })
        .collect();
    if state.is_experience() {
        lines.push(Line::raw(""));
        lines.push(Line::styled(
            format!(
                "Answer with: spine experience update {} --kind answer -m \"...\"",
                state.target_id
            ),
            theme.faint(),
        ));
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
}

fn draw_journal(frame: &mut Frame, state: &WatchState, area: Rect, theme: &Theme) {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.border())
        .title(Span::styled(" Update journal ", theme.faint()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines: Vec<Line<'static>> = Vec::new();
    if !state.updates.is_empty() {
        for item in &state.updates {
            let when = short_time(&cell(item.get("created_at"), ""));
            let kind = cell(item.get("kind"), "update");
            let msg = cell(item.get("message"), "");
            if msg.is_empty() {
                continue;
            }
            lines.push(Line::from(vec![
                Span::styled(format!("{when}  "), theme.dim()),
                Span::styled(format!("[{kind}] "), theme.accent()),
                Span::styled(msg, theme.ink()),
            ]));
        }
    } else if let Some(exp) = &state.experience {
        if let Some(activity) = exp.get("recent_activity").and_then(Value::as_array) {
            for item in activity {
                let when = short_time(&cell(item.get("at"), ""));
                let summary = cell(item.get("text"), "");
                if summary.is_empty() {
                    continue;
                }
                lines.push(Line::from(vec![
                    Span::styled(format!("{when}  "), theme.dim()),
                    Span::styled(summary, theme.ink()),
                ]));
            }
        }
    } else if let Some(run) = &state.run {
        if let Some(stages) = run.get("stages").and_then(Value::as_array) {
            for stage in stages {
                let raw_name = cell(stage.get("name"), "");
                let name = run_stage_label(&raw_name);
                let st = cell(stage.get("status"), "");
                let when = short_time(&cell(
                    stage.get("finished_at").or_else(|| stage.get("started_at")),
                    "",
                ));
                if !name.is_empty() {
                    let text = if st.is_empty() {
                        name.to_string()
                    } else {
                        format!("{name} ({st})")
                    };
                    lines.push(Line::from(vec![
                        Span::styled(format!("{when}  "), theme.dim()),
                        Span::styled(text, theme.ink()),
                    ]));
                }
            }
        }
    }

    if lines.is_empty() {
        lines.push(Line::styled(
            "Updates and milestones will appear here in plain language.",
            theme.dim(),
        ));
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
}

fn draw_notice(frame: &mut Frame, state: &WatchState, area: Rect, theme: &Theme) {
    if state.confirm_cancel {
        let prompt = if state.is_experience() {
            "Pause this experience? Press y to pause, n or Esc to keep running."
        } else {
            "Cancel this run? Press y to cancel, n or Esc to keep running."
        };
        frame.render_widget(Paragraph::new(Line::styled(prompt, theme.amber())), area);
    } else if let Some(err) = &state.error {
        frame.render_widget(Paragraph::new(Line::styled(err.clone(), theme.red())), area);
    } else if let Some(notice) = &state.notice {
        frame.render_widget(
            Paragraph::new(Line::styled(notice.clone(), theme.faint())),
            area,
        );
    } else if state.ended && state.is_finished() {
        let done = if state.is_experience() {
            "Settled. Press q or Esc to go back."
        } else {
            "Finished. Press q or Esc to go back."
        };
        frame.render_widget(Paragraph::new(Line::styled(done, theme.green())), area);
    }
}

fn draw_footer(frame: &mut Frame, state: &WatchState, area: Rect, theme: &Theme) {
    let mut pairs: Vec<(&str, &str)> = Vec::new();
    if state.can_cancel() {
        if state.is_experience() {
            pairs.push(("Pause", "p"));
        } else {
            pairs.push(("Cancel", "c"));
        }
    }
    pairs.push((if state.standalone { "Detach" } else { "Back" }, "q / Esc"));
    pairs.push(("Quit", "Ctrl+Q"));

    let mut spans = Vec::new();
    for (i, (label, key)) in pairs.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled("  |  ", theme.dim()));
        }
        spans.push(Span::styled(*label, theme.ink()));
        spans.push(Span::raw(" "));
        spans.push(Span::styled(*key, theme.dim()));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::KeyEventState;
    use ratatui::Terminal;
    use serde_json::json;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: ratatui::crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    fn render(state: &WatchState, cols: u16, rows: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(cols, rows)).unwrap();
        terminal
            .draw(|frame| draw(frame, state, &Theme::indexed(), "⠋"))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..rows {
            for x in 0..cols {
                out.push_str(buffer[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn renders_opaque_experience_needs_input_and_journal() {
        let mut state = WatchState::new(1, "exp-1".into(), false);
        state.update_experience(
            json!({
                "experience_id": "exp-1",
                "name": "Delivery routing",
                "stage": "needs_input",
                "summary": "Needs one detail before continuing.",
                "questions": [
                    {"id": "q1", "question": "What is the maximum route duration?"}
                ],
                "recent_activity": [
                    {"at": "2026-12-18T09:00:00Z", "actor": "agent", "kind": "milestone", "text": "Reviewed route data"}
                ],
                "experience_runtime": "secret_internal",
                "algorithm": "grpo"
            }),
            Some(vec![json!({
                "update_id": "upd-1",
                "seq": 1,
                "kind": "brief",
                "message": "Initial brief submitted.",
                "created_at": "2026-12-18T08:50:00Z"
            })]),
        );
        let text = render(&state, 100, 30);
        assert!(text.contains("Delivery routing"), "{text}");
        assert!(text.contains("Needs input"), "{text}");
        assert!(
            text.contains("What is the maximum route duration?"),
            "{text}"
        );
        assert!(text.contains("Initial brief submitted."), "{text}");
        assert!(!text.contains("experience_runtime"), "{text}");
        assert!(!text.contains("grpo"), "{text}");
    }

    #[test]
    fn legacy_run_watch_strips_raw_metrics_and_braille() {
        let mut state = WatchState::new(2, "run-7c41".into(), true);
        state.update_run(json!({
            "id": "run-7c41",
            "task_name": "Delivery routing",
            "status": "running",
            "stage": "training",
            "progress": 60,
            "message": "Learning from your scenarios.",
            "metrics": {
                "iteration": 48,
                "total_iterations": 64,
                "episodes": 76800,
                "episodes_per_sec": 248.0,
                "best": {"round": 6, "step": 48, "score": -818.4, "difference": 93.6},
                "checkpoints": [{"name": "ckpt-48", "step": 48, "score": -818.4}]
            }
        }));
        let text = render(&state, 100, 28);
        assert!(text.contains("Delivery routing"), "{text}");
        assert!(text.contains("Training"), "{text}");
        assert!(text.contains("60%"), "{text}");
        assert!(text.contains("Learning from your scenarios."), "{text}");
        for forbidden in ["76800", "248", "-818.4", "ckpt-48", "48 / 64", "episodes/s"] {
            assert!(!text.contains(forbidden), "leaked {forbidden}:\n{text}");
        }
        assert!(
            !text
                .chars()
                .any(|c| ('\u{2800}'..='\u{28ff}').contains(&c) && c != '⠋'),
            "unexpected Braille chart character:\n{text}"
        );
    }

    #[test]
    fn cancel_confirmation_and_detach_keys_work() {
        let mut state = WatchState::new(3, "run-1".into(), false);
        state.update_run(
            json!({"id": "run-1", "status": "running", "stage": "training", "progress": 20}),
        );
        assert_eq!(
            state.handle_key(press(KeyCode::Char('c'))),
            WatchAction::None
        );
        assert!(state.confirm_cancel);
        assert_eq!(
            state.handle_key(press(KeyCode::Char('y'))),
            WatchAction::RequestCancel
        );
        assert!(state.cancel_pending);
        assert_eq!(
            state.handle_key(press(KeyCode::Char('q'))),
            WatchAction::Detach
        );
    }
}
