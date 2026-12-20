//! The full-screen live training watch dashboard: high-resolution 2x4 Unicode Braille
//! metric charts, dual progress bars, training stats, saved versions, events, learned
//! takeaways, interactive pause/cancel, logs/details view, and help overlay.
//! Zero external chart crates.
//!
//! Reads canonical sanitized `training` metrics from `GET /v1/experiences/{id}/status`
//! (gracefully falling back to plain-language status when `training` is absent/null,
//! and keeping legacy `/v1/runs/{id}` support on 404).

use std::time::Instant;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};
use ratatui::Frame;
use serde_json::Value;
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::theme::Theme;
use crate::commands::format::{
    finished, percent, sanitize_run, stage_label as run_stage_label, status_label,
};
use crate::opaque::{
    default_summary_for_stage, is_safe_public_text, sanitize_experience_status,
    sanitize_experience_update_item, sanitize_text, stage_label as exp_stage_label,
};
use crate::output::cell;

const BRAILLE_BITS: [[u8; 4]; 2] = [
    [0x01, 0x02, 0x04, 0x40], // left column (sub_x = 0): dots 1, 2, 3, 7
    [0x08, 0x10, 0x20, 0x80], // right column (sub_x = 1): dots 4, 5, 6, 8
];

const MINI_BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrainingMetrics {
    pub round: Option<u64>,
    pub total_rounds: Option<u64>,
    pub step: Option<u64>,
    pub total_steps: Option<u64>,
    pub episodes: Option<u64>,
    pub adaptive: bool,
    pub phase: Option<String>,
    pub beats_baseline: Option<bool>,
    pub stale_rounds: Option<u64>,
    pub elapsed_seconds: Option<f64>,
    pub eta_seconds: Option<f64>,
    pub actors: Option<u64>,
    pub rollouts: Option<u64>,
    pub simulations: Option<u64>,
    pub episodes_per_sec: Option<f64>,
    pub best: Option<BestMetric>,
    pub points: Vec<MetricPoint>,
    pub checkpoints: Vec<CheckpointRow>,
    pub events: Vec<EventRow>,
    pub learned: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BestMetric {
    pub round: Option<u64>,
    pub step: Option<u64>,
    pub score: Option<f64>,
    pub difference: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MetricPoint {
    pub step: Option<u64>,
    pub round: Option<u64>,
    pub policy_score: Option<f64>,
    pub selection_score: Option<f64>,
    pub baseline_score: Option<f64>,
    pub difference: Option<f64>,
    pub episodes_per_sec: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CheckpointRow {
    pub name: Option<String>,
    pub round: Option<u64>,
    pub step: Option<u64>,
    pub score: Option<f64>,
    pub difference: Option<f64>,
    pub best: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EventRow {
    pub at: Option<String>,
    pub elapsed_seconds: Option<f64>,
    pub message: String,
}

impl TrainingMetrics {
    pub fn from_experience(exp: &Value) -> Option<Self> {
        let obj = exp.get("training")?.as_object()?;
        let best = obj
            .get("best")
            .and_then(Value::as_object)
            .map(|b| BestMetric {
                round: b.get("round").and_then(Value::as_u64),
                step: b.get("step").and_then(Value::as_u64),
                score: finite_f64(b.get("score")),
                difference: finite_f64(b.get("difference")),
            })
            .filter(|b| {
                b.round.is_some() || b.step.is_some() || b.score.is_some() || b.difference.is_some()
            });

        let points = obj
            .get("points")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(Value::as_object)
                    .map(|row| MetricPoint {
                        step: row.get("step").and_then(Value::as_u64),
                        round: row.get("round").and_then(Value::as_u64),
                        policy_score: finite_f64(row.get("policy_score")),
                        selection_score: finite_f64(row.get("selection_score")),
                        baseline_score: finite_f64(row.get("baseline_score")),
                        difference: finite_f64(row.get("difference")),
                        episodes_per_sec: nonneg_f64(row.get("episodes_per_sec")),
                    })
                    .collect()
            })
            .unwrap_or_default();

        let checkpoints = obj
            .get("checkpoints")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(Value::as_object)
                    .map(|row| CheckpointRow {
                        name: row.get("name").and_then(Value::as_str).map(String::from),
                        round: row.get("round").and_then(Value::as_u64),
                        step: row.get("step").and_then(Value::as_u64),
                        score: finite_f64(row.get("score")),
                        difference: finite_f64(row.get("difference")),
                        best: row.get("best").and_then(Value::as_bool).unwrap_or(false),
                    })
                    .collect()
            })
            .unwrap_or_default();

        let events = obj
            .get("events")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(Value::as_object)
                    .filter_map(|row| {
                        let message = row.get("message")?.as_str()?.to_string();
                        Some(EventRow {
                            at: row.get("at").and_then(Value::as_str).map(String::from),
                            elapsed_seconds: nonneg_f64(row.get("elapsed_seconds")),
                            message,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        let learned = obj
            .get("learned")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();

        Some(Self {
            round: obj.get("round").and_then(Value::as_u64),
            total_rounds: obj.get("total_rounds").and_then(Value::as_u64),
            step: obj.get("step").and_then(Value::as_u64),
            total_steps: obj.get("total_steps").and_then(Value::as_u64),
            episodes: obj.get("episodes").and_then(Value::as_u64),
            adaptive: obj
                .get("adaptive")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            phase: obj.get("phase").and_then(Value::as_str).map(String::from),
            beats_baseline: obj.get("beats_baseline").and_then(Value::as_bool),
            stale_rounds: obj.get("stale_rounds").and_then(Value::as_u64),
            elapsed_seconds: nonneg_f64(obj.get("elapsed_seconds")),
            eta_seconds: nonneg_f64(obj.get("eta_seconds")),
            actors: obj.get("actors").and_then(Value::as_u64),
            rollouts: obj.get("rollouts").and_then(Value::as_u64),
            simulations: obj.get("simulations").and_then(Value::as_u64),
            episodes_per_sec: nonneg_f64(obj.get("episodes_per_sec")),
            best,
            points,
            checkpoints,
            events,
            learned,
        })
    }

    pub fn has_plottable_points(&self) -> bool {
        self.points.iter().any(|p| {
            p.policy_score.is_some() || p.selection_score.is_some() || p.baseline_score.is_some()
        })
    }

    pub fn has_stats_row(&self, is_finished: bool) -> bool {
        self.actors.is_some()
            || self.episodes.is_some()
            || self.phase.is_some()
            || self.rollouts.is_some()
            || self.simulations.is_some()
            || self.episodes_per_sec.is_some_and(|r| r > 0.0)
            || (!is_finished && self.eta_seconds.is_some_and(|e| e > 0.0))
    }

    pub(super) fn baseline_score(&self) -> Option<f64> {
        self.points.iter().rev().find_map(|p| p.baseline_score)
    }

    pub(super) fn latest_policy_score(&self) -> Option<f64> {
        self.points.iter().rev().find_map(|p| p.policy_score)
    }

    pub(super) fn best_score(&self) -> Option<f64> {
        self.best.as_ref().and_then(|b| b.score).or_else(|| {
            self.points
                .iter()
                .filter_map(|p| p.policy_score)
                .max_by(f64::total_cmp)
        })
    }

    pub(crate) fn best_delta(&self) -> Option<f64> {
        self.best
            .as_ref()
            .and_then(|b| b.difference)
            .or_else(|| Some(self.best_score()? - self.baseline_score()?))
    }

    pub(super) fn is_superhuman(&self) -> bool {
        self.beats_baseline == Some(true) || self.best_delta().is_some_and(|d| d > 0.0)
    }
}

pub(crate) fn fmt_latency_ms(ms: f64) -> String {
    if ms < 1.0 {
        format!("{ms:.2} ms")
    } else if ms < 100.0 {
        format!("{ms:.1} ms")
    } else {
        format!("{ms:.0} ms")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RailStep {
    Done,
    Active,
    Stopped,
    Pending,
}

const RAIL_LABELS: [&str; 5] = ["PLAN", "BUILD", "VERIFY", "TRAIN", "SERVE"];

pub(super) fn stage_rail_states(
    stage: &str,
    progress_percent: Option<u64>,
    serving_live: bool,
) -> [RailStep; 5] {
    use RailStep::{Active, Done, Pending, Stopped};
    let serve = if serving_live { Done } else { Pending };
    match stage {
        "idle" => [Active, Pending, Pending, Pending, serve],
        "setting_up" => match progress_percent.unwrap_or(0) {
            0..=32 => [Active, Pending, Pending, Pending, serve],
            33..=65 => [Done, Active, Pending, Pending, serve],
            _ => [Done, Done, Active, Pending, serve],
        },
        "training" => [Done, Done, Done, Active, serve],
        "updating" => [Done, Done, Active, Pending, serve],
        "ready" => [Done, Done, Done, Done, serve],
        "needs_input" => [Done, Done, Stopped, Pending, serve],
        "paused" | "archived" => [Done, Done, Done, Stopped, serve],
        "error" => [Done, Done, Done, Stopped, Pending],
        _ => [Active, Pending, Pending, Pending, serve],
    }
}

pub(super) fn stage_rail_line(
    stage: &str,
    progress_percent: Option<u64>,
    serving_live: bool,
    room: usize,
    spinner: &str,
    theme: &Theme,
    include_right_status: bool,
) -> Line<'static> {
    let states = stage_rail_states(stage, progress_percent, serving_live);
    let connector = if room >= 72 { " ─── " } else { " ─ " };
    let stopped_style = match stage {
        "needs_input" => theme.amber(),
        "error" => theme.red(),
        _ => theme.faint(),
    };

    let mut spans = Vec::with_capacity(20);
    for (idx, (label, step)) in RAIL_LABELS.iter().zip(states.iter()).enumerate() {
        if idx > 0 {
            let prev_done = states[idx - 1] == RailStep::Done;
            let conn_style = if prev_done && matches!(step, RailStep::Done | RailStep::Active) {
                theme.green()
            } else {
                theme.track()
            };
            spans.push(Span::styled(connector, conn_style));
        }
        let (glyph, g_style, l_style) = match step {
            RailStep::Done => {
                if idx == 4 && serving_live {
                    (
                        "▪",
                        theme.green().add_modifier(Modifier::BOLD),
                        theme.green().add_modifier(Modifier::BOLD),
                    )
                } else {
                    ("▪", theme.green(), theme.secondary())
                }
            }
            RailStep::Active => (
                spinner,
                theme.accent().add_modifier(Modifier::BOLD),
                theme.accent().add_modifier(Modifier::BOLD),
            ),
            RailStep::Stopped => (
                "◇",
                stopped_style.add_modifier(Modifier::BOLD),
                stopped_style.add_modifier(Modifier::BOLD),
            ),
            RailStep::Pending => ("○", theme.dim(), theme.dim()),
        };
        spans.push(Span::styled(format!("{glyph} "), g_style));
        spans.push(Span::styled((*label).to_string(), l_style));
    }

    if include_right_status && serving_live && room >= 68 {
        let used: usize = spans.iter().map(|s| width(&s.content)).sum();
        let tag = "LIVE";
        if used + 3 + tag.len() <= room {
            spans.push(Span::styled(" · ", theme.dim()));
            spans.push(Span::styled(
                tag.to_string(),
                theme.green().add_modifier(Modifier::BOLD),
            ));
        }
    }

    Line::from(spans)
}

pub(crate) fn plain_stage_rail(
    stage: &str,
    progress_percent: Option<u64>,
    serving_live: bool,
) -> String {
    let states = stage_rail_states(stage, progress_percent, serving_live);
    let mut parts = Vec::with_capacity(5);
    for (label, step) in RAIL_LABELS.iter().zip(states.iter()) {
        let glyph = match step {
            RailStep::Done => "▪",
            RailStep::Active => "◈",
            RailStep::Stopped => "◇",
            RailStep::Pending => "○",
        };
        parts.push(format!("{glyph} {label}"));
    }
    parts.join(" ─ ")
}

pub(crate) fn adaptive_phase_label(phase: &str) -> &'static str {
    match phase {
        "warmup" => "warmup",
        "improving" => "improving",
        "plateau_watch" => "converging",
        "converged" => "converged",
        "plateau" => "plateaued",
        "budget_limit" => "budget cap",
        _ => "running",
    }
}

fn finite_f64(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| n.is_finite())
}

fn nonneg_f64(value: Option<&Value>) -> Option<f64> {
    finite_f64(value).filter(|n| *n >= 0.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchPanelMode {
    Dashboard,
    Logs { scroll: usize },
    Help,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancelPrompt {
    None,
    Confirming,
    Sending,
    Notice { text: String, error: bool },
}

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
    pub return_to_workspace: bool,
    pub experience: Option<Value>,
    pub training: Option<TrainingMetrics>,
    pub updates: Vec<Value>,
    pub run: Option<Value>,
    pub ended: bool,
    pub error: Option<String>,
    pub panel: WatchPanelMode,
    pub cancel: CancelPrompt,
    pub token_summary: Option<(u64, u64)>,
    pub opened_at: Instant,
    pub last_poll_at: Instant,
}

impl WatchState {
    pub fn new(job: u64, target_id: String, standalone: bool) -> Self {
        let now = Instant::now();
        Self {
            job,
            target_id,
            standalone,
            return_to_workspace: false,
            experience: None,
            training: None,
            updates: Vec::new(),
            run: None,
            ended: false,
            error: None,
            panel: WatchPanelMode::Dashboard,
            cancel: CancelPrompt::None,
            token_summary: None,
            opened_at: now,
            last_poll_at: now,
        }
    }

    pub fn update_experience(&mut self, status: Value, updates: Option<Vec<Value>>) {
        let clean = sanitize_experience_status(&status);
        if let Some(items) = updates {
            self.updates = items.iter().map(sanitize_experience_update_item).collect();
        }
        self.training = TrainingMetrics::from_experience(&clean);
        self.experience = Some(clean);
        self.run = None;
        self.error = None;
        self.last_poll_at = Instant::now();
        if self.is_finished()
            && matches!(
                self.cancel,
                CancelPrompt::Confirming | CancelPrompt::Sending
            )
        {
            self.cancel = CancelPrompt::None;
        }
    }

    pub fn update_run(&mut self, run: Value) {
        let clean = sanitize_run(&run);
        self.run = Some(clean);
        self.experience = None;
        self.training = None;
        self.error = None;
        self.last_poll_at = Instant::now();
        if self.is_finished()
            && matches!(
                self.cancel,
                CancelPrompt::Confirming | CancelPrompt::Sending
            )
        {
            self.cancel = CancelPrompt::None;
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
        !self.ended
            && !self.is_finished()
            && !matches!(self.cancel, CancelPrompt::Sending)
            && !self.cancel_requested()
    }

    fn cancel_requested(&self) -> bool {
        self.run
            .as_ref()
            .and_then(|r| r.get("cancel_requested"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub fn apply_cancel_ok(&mut self, value: Value) {
        if self.is_experience() || value.get("experience_id").is_some() {
            self.update_experience(value, None);
            self.cancel = CancelPrompt::Notice {
                text: "Experience paused.".into(),
                error: false,
            };
        } else {
            let status = value
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            self.update_run(value);
            let text = if status == "cancelled" {
                "Run cancelled.".into()
            } else {
                "Cancellation requested; the run stops at its next step.".into()
            };
            self.cancel = CancelPrompt::Notice { text, error: false };
        }
    }

    pub fn apply_cancel_err(&mut self, err: String) {
        self.cancel = CancelPrompt::Notice {
            text: format!("Could not stop: {err}"),
            error: true,
        };
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> WatchAction {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('q') {
            return WatchAction::Quit;
        }
        if ctrl && key.code == KeyCode::Char('c') {
            return WatchAction::Detach;
        }

        if matches!(self.cancel, CancelPrompt::Notice { .. }) {
            self.cancel = CancelPrompt::None;
            if key.code == KeyCode::Esc {
                return WatchAction::None;
            }
        }

        if matches!(self.cancel, CancelPrompt::Confirming) {
            match key.code {
                KeyCode::Char('y' | 'Y') | KeyCode::Enter => {
                    self.cancel = CancelPrompt::Sending;
                    return WatchAction::RequestCancel;
                }
                KeyCode::Char('n' | 'N' | 'q') | KeyCode::Esc => {
                    self.cancel = CancelPrompt::None;
                }
                _ => {}
            }
            return WatchAction::None;
        }

        match self.panel {
            WatchPanelMode::Help => match key.code {
                KeyCode::Char('?' | 'q') | KeyCode::Esc | KeyCode::Enter => {
                    self.panel = WatchPanelMode::Dashboard;
                }
                _ => {}
            },
            WatchPanelMode::Logs { ref mut scroll } => match key.code {
                KeyCode::Char('l' | 'q') | KeyCode::Esc => {
                    self.panel = WatchPanelMode::Dashboard;
                }
                KeyCode::Char('?') => {
                    self.panel = WatchPanelMode::Help;
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    *scroll = scroll.saturating_sub(1);
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    *scroll = scroll.saturating_add(1);
                }
                KeyCode::PageUp => {
                    *scroll = scroll.saturating_sub(10);
                }
                KeyCode::PageDown => {
                    *scroll = scroll.saturating_add(10);
                }
                KeyCode::Home | KeyCode::Char('g') => {
                    *scroll = 0;
                }
                KeyCode::End | KeyCode::Char('G') => {
                    *scroll = usize::MAX / 2;
                }
                _ => {}
            },
            WatchPanelMode::Dashboard => match key.code {
                KeyCode::Char('q') | KeyCode::Esc => return WatchAction::Detach,
                KeyCode::Enter if self.ended || self.is_finished() => return WatchAction::Detach,
                KeyCode::Char('l') => {
                    self.panel = WatchPanelMode::Logs { scroll: 0 };
                }
                KeyCode::Char('?') => {
                    self.panel = WatchPanelMode::Help;
                }
                KeyCode::Char('c' | 'p') if self.can_cancel() => {
                    self.cancel = CancelPrompt::Confirming;
                }
                KeyCode::Char('c' | 'p') if self.cancel_requested() => {
                    self.cancel = CancelPrompt::Notice {
                        text: "Cancellation already requested; the run stops at its next step."
                            .into(),
                        error: false,
                    };
                }
                _ => {}
            },
        }
        WatchAction::None
    }
}

// ---------------------------------------------------------------------------
// 2x4 Unicode Braille Canvas with Superhuman Zone, Baseline & Registration Marks
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Layer {
    Grid = 0,
    Stem = 1,
    FillBelow = 2,
    FillAbove = 3,
    Baseline = 4,
    Selection = 5,
    PolicyBelow = 6,
    PolicyAbove = 7,
    Best = 8,
}

#[derive(Debug, Clone, Copy, Default)]
struct BrailleCell {
    masks: [u8; 9],
    overlay: Option<(char, Style)>,
}

struct BrailleCanvas {
    cols: usize,
    rows: usize,
    cells: Vec<BrailleCell>,
}

impl BrailleCanvas {
    fn new(cols: usize, rows: usize) -> Self {
        Self {
            cols,
            rows,
            cells: vec![BrailleCell::default(); cols * rows],
        }
    }

    fn pixel_w(&self) -> usize {
        self.cols * 2
    }

    fn pixel_h(&self) -> usize {
        self.rows * 4
    }

    fn set(&mut self, px: usize, py: usize, layer: Layer) {
        if px >= self.pixel_w() || py >= self.pixel_h() {
            return;
        }
        let cx = px / 2;
        let cy = py / 4;
        let sx = px % 2;
        let sy = py % 4;
        self.cells[cy * self.cols + cx].masks[layer as usize] |= BRAILLE_BITS[sx][sy];
    }

    fn set_overlay(&mut self, cx: usize, cy: usize, ch: char, style: Style) {
        if cx < self.cols && cy < self.rows {
            self.cells[cy * self.cols + cx].overlay = Some((ch, style));
        }
    }

    fn region_busy(&self, cy: usize, start: usize, len: usize) -> bool {
        if cy >= self.rows || start + len > self.cols {
            return true;
        }
        (start..start + len).any(|cx| {
            let c = &self.cells[cy * self.cols + cx];
            c.overlay.is_some()
                || c.masks[Layer::PolicyAbove as usize] != 0
                || c.masks[Layer::PolicyBelow as usize] != 0
                || c.masks[Layer::Best as usize] != 0
        })
    }

    fn draw_label_right_avoiding(&mut self, preferred_cy: usize, text: &str, style: Style) {
        let chars: Vec<char> = text.chars().collect();
        if chars.len() + 2 > self.cols || self.rows == 0 {
            return;
        }
        let start = self.cols.saturating_sub(chars.len());
        let mut candidates = Vec::with_capacity(3);
        candidates.push(preferred_cy.min(self.rows - 1));
        if preferred_cy > 0 {
            candidates.push(preferred_cy - 1);
        }
        if preferred_cy + 1 < self.rows {
            candidates.push(preferred_cy + 1);
        }
        let chosen = candidates
            .iter()
            .copied()
            .find(|&cy| !self.region_busy(cy, start, chars.len()))
            .unwrap_or(preferred_cy.min(self.rows - 1));
        for (i, ch) in chars.into_iter().enumerate() {
            if self.cells[chosen * self.cols + start + i].overlay.is_none() {
                self.set_overlay(start + i, chosen, ch, style);
            }
        }
    }

    fn draw_callout_near(&mut self, cx: usize, cy: usize, text: &str, style: Style) {
        let chars: Vec<char> = text.chars().collect();
        let len = chars.len();
        if len == 0 || len + 3 > self.cols {
            return;
        }
        let mut spots: Vec<(usize, usize)> = Vec::new();
        if cx > len {
            spots.push((cx - len - 1, cy));
        }
        if cx + 2 + len <= self.cols {
            spots.push((cx + 2, cy));
        }
        if cy > 0 {
            let top_start = cx
                .saturating_sub(len / 2)
                .min(self.cols.saturating_sub(len));
            spots.push((top_start, cy - 1));
        }
        if let Some((start, row)) = spots
            .into_iter()
            .find(|&(s, r)| !self.region_busy(r, s, len))
        {
            for (i, ch) in chars.into_iter().enumerate() {
                self.set_overlay(start + i, row, ch, style);
            }
        }
    }

    fn mark_best(&mut self, px: usize, py: usize, theme: &Theme) -> (usize, usize) {
        let cx = (px / 2).min(self.cols.saturating_sub(1));
        let cy = (py / 4).min(self.rows.saturating_sub(1));
        if self.cols > 0 && self.rows > 0 {
            self.set_overlay(cx, cy, '◆', theme.green().add_modifier(Modifier::BOLD));
        }
        (cx, cy)
    }

    fn mark_live(&mut self, px: usize, py: usize, ch: char, style: Style) {
        let cx = (px / 2).min(self.cols.saturating_sub(1));
        let cy = (py / 4).min(self.rows.saturating_sub(1));
        if self.cols > 0 && self.rows > 0 && self.cells[cy * self.cols + cx].overlay.is_none() {
            self.set_overlay(cx, cy, ch, style);
        }
    }

    fn vertical_stem(&mut self, px: usize, py_start: usize, py_end: usize) {
        let (lo, hi) = if py_start <= py_end {
            (py_start, py_end)
        } else {
            (py_end, py_start)
        };
        for py in lo..=hi {
            if py.is_multiple_of(2) {
                self.set(px, py, Layer::Stem);
            }
        }
    }

    fn horizontal_dashed(&mut self, py: usize, layer: Layer, on: usize, period: usize) {
        let period = period.max(1);
        for px in 0..self.pixel_w() {
            if px % period < on {
                self.set(px, py, layer);
            }
        }
    }

    fn into_lines(self, theme: &Theme) -> Vec<Line<'static>> {
        let mut out = Vec::with_capacity(self.rows);
        for cy in 0..self.rows {
            let mut spans: Vec<Span<'static>> = Vec::new();
            let mut cur_style: Option<Style> = None;
            let mut buf = String::new();
            for cx in 0..self.cols {
                let cell = self.cells[cy * self.cols + cx];
                let (ch, style) = if let Some((ov_ch, ov_style)) = cell.overlay {
                    (ov_ch, ov_style)
                } else if cell.masks[Layer::Best as usize] != 0 {
                    (
                        char::from_u32(0x2800 + u32::from(cell.masks[Layer::Best as usize]))
                            .unwrap_or(' '),
                        theme.green().add_modifier(Modifier::BOLD),
                    )
                } else if cell.masks[Layer::PolicyAbove as usize] != 0 {
                    (
                        char::from_u32(0x2800 + u32::from(cell.masks[Layer::PolicyAbove as usize]))
                            .unwrap_or(' '),
                        theme.green().add_modifier(Modifier::BOLD),
                    )
                } else if cell.masks[Layer::PolicyBelow as usize] != 0 {
                    (
                        char::from_u32(0x2800 + u32::from(cell.masks[Layer::PolicyBelow as usize]))
                            .unwrap_or(' '),
                        theme.accent().add_modifier(Modifier::BOLD),
                    )
                } else if cell.masks[Layer::Selection as usize] != 0 {
                    (
                        char::from_u32(0x2800 + u32::from(cell.masks[Layer::Selection as usize]))
                            .unwrap_or(' '),
                        theme.orange(),
                    )
                } else if cell.masks[Layer::Baseline as usize] != 0 {
                    (
                        char::from_u32(0x2800 + u32::from(cell.masks[Layer::Baseline as usize]))
                            .unwrap_or(' '),
                        theme.amber(),
                    )
                } else if cell.masks[Layer::FillAbove as usize] != 0 {
                    (
                        char::from_u32(0x2800 + u32::from(cell.masks[Layer::FillAbove as usize]))
                            .unwrap_or(' '),
                        theme.fill_above(),
                    )
                } else if cell.masks[Layer::FillBelow as usize] != 0 {
                    (
                        char::from_u32(0x2800 + u32::from(cell.masks[Layer::FillBelow as usize]))
                            .unwrap_or(' '),
                        theme.fill(),
                    )
                } else if cell.masks[Layer::Stem as usize] != 0 {
                    (
                        char::from_u32(0x2800 + u32::from(cell.masks[Layer::Stem as usize]))
                            .unwrap_or(' '),
                        theme.border_strong(),
                    )
                } else if cell.masks[Layer::Grid as usize] != 0 {
                    (
                        char::from_u32(0x2800 + u32::from(cell.masks[Layer::Grid as usize]))
                            .unwrap_or(' '),
                        theme.track(),
                    )
                } else {
                    (' ', Style::new())
                };
                if cur_style == Some(style) {
                    buf.push(ch);
                } else {
                    if !buf.is_empty() {
                        spans.push(Span::styled(
                            std::mem::take(&mut buf),
                            cur_style.unwrap_or_default(),
                        ));
                    }
                    cur_style = Some(style);
                    buf.push(ch);
                }
            }
            if !buf.is_empty() {
                spans.push(Span::styled(buf, cur_style.unwrap_or_default()));
            }
            out.push(Line::from(spans));
        }
        out
    }
}

/// Compact dual-tone Braille sparkline for the Workspace detail panel.
pub(super) fn mini_braille_lines(
    training: &TrainingMetrics,
    cols: usize,
    rows: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    if cols < 10 || rows < 2 || !training.has_plottable_points() {
        return Vec::new();
    }
    let mut y_vals = Vec::new();
    for pt in &training.points {
        if let Some(v) = pt.policy_score {
            y_vals.push(v);
        }
        if let Some(v) = pt.baseline_score {
            y_vals.push(v);
        }
    }
    if y_vals.is_empty() {
        return Vec::new();
    }
    let raw_min = y_vals.iter().copied().fold(f64::INFINITY, f64::min);
    let raw_max = y_vals.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let (y_min, y_max) = nice_y_bounds(raw_min, raw_max);

    let uses_step =
        training.points.iter().any(|p| p.step.is_some()) || training.total_steps.is_some();
    let x_of = |idx: usize, pt: &MetricPoint| -> f64 {
        if uses_step {
            pt.step.or(pt.round).unwrap_or(idx as u64) as f64
        } else {
            pt.round.unwrap_or(idx as u64) as f64
        }
    };
    let max_pt_x = training
        .points
        .iter()
        .enumerate()
        .map(|(i, p)| x_of(i, p))
        .fold(0.0_f64, f64::max);
    let x_min = 0.0_f64;
    let x_max = if uses_step {
        training
            .total_steps
            .map_or(max_pt_x, |t| (t as f64).max(max_pt_x))
    } else {
        training
            .total_rounds
            .map_or(max_pt_x, |t| (t as f64).max(max_pt_x))
    }
    .max(1.0);

    let mut canvas = BrailleCanvas::new(cols, rows);
    let ph = canvas.pixel_h();
    let pw = canvas.pixel_w();
    let map_x = |x: f64| -> usize {
        (((x - x_min) / (x_max - x_min)).clamp(0.0, 1.0) * (pw - 1) as f64).round() as usize
    };
    let map_y = |y: f64| -> usize {
        ((1.0 - ((y - y_min) / (y_max - y_min)).clamp(0.0, 1.0)) * (ph - 1) as f64).round() as usize
    };

    let base_py = training.baseline_score().map(map_y);
    if let Some(bpy) = base_py {
        canvas.horizontal_dashed(bpy, Layer::Baseline, 2, 4);
    }
    let policy_pts: Vec<(f64, f64)> = training
        .points
        .iter()
        .enumerate()
        .filter_map(|(i, p)| p.policy_score.map(|y| (x_of(i, p), y)))
        .collect();
    draw_series_smooth(
        &mut canvas,
        &policy_pts,
        x_min,
        x_max,
        y_min,
        y_max,
        base_py,
        true,
        false,
    );
    if let Some(best_s) = training.best_score() {
        let best_x = training
            .best
            .as_ref()
            .and_then(|b| {
                if uses_step {
                    b.step.or(b.round)
                } else {
                    b.round.or(b.step)
                }
            })
            .map(|v| v as f64)
            .or_else(|| {
                policy_pts
                    .iter()
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(x, _)| *x)
            });
        if let Some(bx) = best_x {
            canvas.mark_best(map_x(bx), map_y(best_s), theme);
        }
    }
    canvas.into_lines(theme)
}

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

pub fn draw(frame: &mut Frame, state: &WatchState, theme: &Theme, spinner: &str) {
    let outer = frame.area();
    let pad_top = u16::from(outer.height >= 24);
    let pad_bottom = u16::from(outer.height >= 36);
    let pad_x = if outer.width >= 24 { 2 } else { 0 };
    let area = Rect {
        x: outer.x + pad_x,
        y: outer.y + pad_top,
        width: outer.width.saturating_sub(pad_x * 2),
        height: outer.height.saturating_sub(pad_top + pad_bottom),
    };
    if area.width < 12 || area.height < 8 {
        frame.render_widget(
            Paragraph::new(Line::styled(
                format!("Watching {}…", state.target_id),
                theme.faint(),
            )),
            outer,
        );
        return;
    }

    if let WatchPanelMode::Logs { scroll } = state.panel {
        draw_logs_screen(frame, state, area, theme, spinner, scroll);
        return;
    }

    if state.training.is_some() {
        draw_training_dashboard(frame, state, area, theme, spinner);
    } else {
        draw_plain_watch(frame, state, area, theme, spinner);
    }

    if state.panel == WatchPanelMode::Help {
        draw_help_overlay(frame, state, outer, theme);
    }
}

fn draw_training_dashboard(
    frame: &mut Frame,
    state: &WatchState,
    area: Rect,
    theme: &Theme,
    spinner: &str,
) {
    let is_finished = state.is_finished();
    let show_rail = area.height >= 18;
    let rail_h: u16 = u16::from(show_rail);
    let bars_h: u16 = 1;
    let has_telemetry = state.training.as_ref().is_some_and(|t| {
        t.best_score().is_some()
            || t.baseline_score().is_some()
            || t.step.is_some()
            || t.episodes.is_some()
    });
    let telemetry_h: u16 = if !has_telemetry {
        0
    } else if area.width >= 76 && area.height >= 26 {
        3
    } else {
        1
    };
    let show_stats = state
        .training
        .as_ref()
        .is_some_and(|t| t.has_stats_row(is_finished))
        || state.token_summary.is_some();
    let stats_h: u16 = u16::from(show_stats);
    let gap_a: u16 = u16::from(area.height >= 36);

    let learned_len = state.training.as_ref().map_or(0, |t| t.learned.len());
    let learned_h: u16 = if learned_len > 0 && area.height >= 28 {
        let cap = if area.height >= 34 { 3 } else { 2 };
        (learned_len.min(cap) as u16) + 2
    } else {
        0
    };

    let bottom_h: u16 = if area.height >= 34 {
        7
    } else if area.height >= 26 {
        5
    } else if area.height >= 21 {
        4
    } else {
        0
    };
    let gap_c: u16 = u16::from(bottom_h > 0 && area.height >= 35);

    let [header, rail, _, bars, telemetry, stats, main_area, _, bottom, learned, footer] =
        Layout::vertical([
            Constraint::Length(2),
            Constraint::Length(rail_h),
            Constraint::Length(gap_a),
            Constraint::Length(bars_h),
            Constraint::Length(telemetry_h),
            Constraint::Length(stats_h),
            Constraint::Min(7),
            Constraint::Length(gap_c),
            Constraint::Length(bottom_h),
            Constraint::Length(learned_h),
            Constraint::Length(1),
        ])
        .areas(area);

    draw_header(frame, state, header, theme, spinner);
    if show_rail {
        draw_stage_rail(frame, state, rail, theme, spinner);
    }
    draw_progress_bars(frame, state, bars, theme, !show_stats && telemetry_h == 0);
    if telemetry_h > 0 {
        draw_telemetry_strip(frame, state, telemetry, theme);
    }
    if show_stats {
        draw_stats_row(frame, state, stats, theme);
    }

    let questions = clarifying_questions(state);
    if let Some(training) = state.training.as_ref().filter(|t| t.has_plottable_points()) {
        if !questions.is_empty() && main_area.height >= 12 {
            let q_h = (questions.len().min(2) as u16) + 2;
            let [chart_a, q_a] =
                Layout::vertical([Constraint::Min(7), Constraint::Length(q_h)]).areas(main_area);
            draw_score_chart(frame, training, is_finished || state.ended, chart_a, theme);
            draw_questions(frame, state, &questions, q_a, theme);
        } else {
            draw_score_chart(
                frame,
                training,
                is_finished || state.ended,
                main_area,
                theme,
            );
        }
    } else if !questions.is_empty() && main_area.height >= 10 {
        let q_h = (questions.len() as u16 + 4).min(main_area.height / 2);
        let [q_a, s_a] =
            Layout::vertical([Constraint::Length(q_h), Constraint::Min(4)]).areas(main_area);
        draw_questions(frame, state, &questions, q_a, theme);
        draw_status_card(frame, state, s_a, theme, spinner);
    } else {
        draw_status_card(frame, state, main_area, theme, spinner);
    }

    if bottom_h > 0 {
        draw_bottom_split(frame, state, bottom, theme);
    }
    if learned_h > 0 {
        draw_learned_box(frame, state, learned, theme);
    }
    draw_footer(frame, state, footer, theme, spinner);
}

fn draw_plain_watch(
    frame: &mut Frame,
    state: &WatchState,
    area: Rect,
    theme: &Theme,
    spinner: &str,
) {
    let [header, _, summary_area, _, body_area, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Length(8),
        Constraint::Length(1),
        Constraint::Min(4),
        Constraint::Length(1),
    ])
    .areas(area);

    draw_header(frame, state, header, theme, spinner);
    draw_status_card(frame, state, summary_area, theme, spinner);

    let questions = clarifying_questions(state);
    if !questions.is_empty() && body_area.height >= 10 {
        let q_height = (questions.len() as u16 + 4).min(body_area.height / 2);
        let [q_area, _, journal_area] = Layout::vertical([
            Constraint::Length(q_height),
            Constraint::Length(1),
            Constraint::Min(3),
        ])
        .areas(body_area);
        draw_questions(frame, state, &questions, q_area, theme);
        draw_journal(frame, state, journal_area, theme);
    } else if !questions.is_empty() {
        draw_questions(frame, state, &questions, body_area, theme);
    } else {
        draw_journal(frame, state, body_area, theme);
    }
    draw_footer(frame, state, footer, theme, spinner);
}

fn draw_header(frame: &mut Frame, state: &WatchState, area: Rect, theme: &Theme, spinner: &str) {
    let [line1, line2] =
        Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(area);

    let (title, project_slug, started_raw) = if let Some(exp) = &state.experience {
        let name = cell(exp.get("name"), "");
        let title = if name.is_empty() {
            "Experience".to_string()
        } else {
            name
        };
        let slug = exp.get("project_slug").and_then(Value::as_str);
        let started = exp
            .get("started_at")
            .and_then(Value::as_str)
            .or_else(|| exp.get("created_at").and_then(Value::as_str));
        (title, slug, started)
    } else if let Some(run) = &state.run {
        let name = cell(run.get("task_name"), "");
        let title = if name.is_empty() {
            "Training run".to_string()
        } else {
            name
        };
        let started = run
            .get("started_at")
            .and_then(Value::as_str)
            .or_else(|| run.get("created_at").and_then(Value::as_str));
        (title, None, started)
    } else {
        (format!("Watching {}", state.target_id), None, None)
    };

    let right1 = started_raw.map(|ts| {
        Line::from(vec![
            Span::styled("started ", theme.dim()),
            Span::styled(fmt_utc_header(ts), theme.ink()),
        ])
        .right_aligned()
    });
    let right1_w = right1.as_ref().map_or(0, |l| l.width() + 2);
    let left1_room = (line1.width as usize).saturating_sub(right1_w);

    let id_w = width(&state.target_id);
    let slug_w = project_slug.map_or(0, |s| width("  ·  ") + width(s));
    let show_slug = project_slug.is_some() && width(&title) + id_w + 2 + slug_w <= left1_room;
    let title_room = left1_room
        .saturating_sub(id_w + 2 + if show_slug { slug_w } else { 0 })
        .max(8);

    let mut left1_spans = vec![
        Span::styled(clip(&title, title_room), theme.bold()),
        Span::raw("  "),
        Span::styled(state.target_id.clone(), theme.dim()),
    ];
    if show_slug {
        if let Some(slug) = project_slug {
            left1_spans.push(Span::styled("  ·  ", theme.dim()));
            left1_spans.push(Span::styled(slug.to_string(), theme.faint()));
        }
    }
    frame.render_widget(Paragraph::new(Line::from(left1_spans)), line1);
    if let Some(right1) = right1 {
        frame.render_widget(Paragraph::new(right1), line1);
    }

    // Line 2: bracketed uppercase mono status chips | round X[/Y]  elapsed <dur>
    let mut right2_spans: Vec<Span<'static>> = Vec::new();
    if let Some(t) = state.training.as_ref() {
        if let Some(round) = t.round {
            right2_spans.push(Span::styled("round ", theme.dim()));
            if let Some(total) = t.total_rounds.filter(|n| *n > 0) {
                right2_spans.push(Span::styled(format!("{round}/{total}"), theme.ink()));
            } else if let Some(phase) = t.phase.as_deref() {
                right2_spans.push(Span::styled(
                    format!("{round} ({})", adaptive_phase_label(phase)),
                    theme.ink(),
                ));
            } else {
                right2_spans.push(Span::styled(round.to_string(), theme.ink()));
            }
            right2_spans.push(Span::raw("   "));
        }
    }
    right2_spans.push(Span::styled("elapsed ", theme.dim()));
    right2_spans.push(Span::styled(
        fmt_duration_compact(compute_elapsed_seconds(state)),
        theme.ink(),
    ));
    let right2 = Line::from(right2_spans).right_aligned();
    let max_left2 = (line2.width as usize).saturating_sub(right2.width() + 2);

    let mut left2_spans: Vec<Span<'static>> = Vec::new();
    let mut used_left2 = 0usize;
    let push_chip = |spans: &mut Vec<Span<'static>>, used: &mut usize, chip: Vec<Span<'static>>| {
        let gap = usize::from(!spans.is_empty());
        let cw: usize = chip.iter().map(|s| width(&s.content)).sum();
        if *used + gap + cw <= max_left2 || spans.is_empty() {
            if gap > 0 {
                spans.push(Span::raw(" "));
            }
            spans.extend(chip);
            *used += gap + cw;
        }
    };

    if let Some(exp) = &state.experience {
        let stage = cell(exp.get("stage"), "setting_up");
        let label = exp_stage_label(&stage);
        let active = matches!(stage.as_str(), "setting_up" | "training" | "updating");
        let pill = stage_style(&stage, theme);
        let glyph = if active && !state.ended {
            spinner
        } else {
            "▪"
        };
        push_chip(
            &mut left2_spans,
            &mut used_left2,
            theme.status_chip(glyph, label, pill),
        );
        if state
            .training
            .as_ref()
            .is_some_and(TrainingMetrics::is_superhuman)
        {
            push_chip(
                &mut left2_spans,
                &mut used_left2,
                theme.status_chip("◆", "above current", theme.green()),
            );
        }
        if exp
            .pointer("/serving/live")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            push_chip(
                &mut left2_spans,
                &mut used_left2,
                theme.status_chip("▪", "serving", theme.green()),
            );
        } else if let Some(verdict) = exp.pointer("/improvement/verdict").and_then(Value::as_str) {
            let (v_label, v_style) = match verdict {
                "improved" => ("improved", theme.green()),
                "no_measurable_gain" => ("no gain yet", theme.amber()),
                _ => ("inconclusive", theme.faint()),
            };
            push_chip(
                &mut left2_spans,
                &mut used_left2,
                theme.status_chip("▪", v_label, v_style),
            );
        }
    } else if let Some(run) = &state.run {
        let status = cell(run.get("status"), "queued");
        let label = if status == "running" {
            run_stage_label(&cell(run.get("stage"), "")).to_string()
        } else {
            status_label(&status).to_string()
        };
        let active = !finished(run) && !state.ended;
        let pill = match status.as_str() {
            "succeeded" => theme.green(),
            "failed" => theme.red(),
            "cancelled" => theme.amber(),
            _ => theme.accent(),
        };
        push_chip(
            &mut left2_spans,
            &mut used_left2,
            theme.status_chip(if active { spinner } else { "▪" }, &label, pill),
        );
    } else if let Some(err) = &state.error {
        left2_spans.push(Span::styled("✗ ", theme.red()));
        left2_spans.push(Span::styled(
            clip(err, area.width as usize / 2),
            theme.red(),
        ));
    } else {
        push_chip(
            &mut left2_spans,
            &mut used_left2,
            theme.status_chip(spinner, "connecting", theme.accent()),
        );
    }

    frame.render_widget(Paragraph::new(Line::from(left2_spans)), line2);
    frame.render_widget(Paragraph::new(right2), line2);
}

fn draw_stage_rail(
    frame: &mut Frame,
    state: &WatchState,
    area: Rect,
    theme: &Theme,
    spinner: &str,
) {
    let stage = state
        .experience
        .as_ref()
        .and_then(|e| e.get("stage"))
        .and_then(Value::as_str)
        .unwrap_or("training");
    let pct = state
        .experience
        .as_ref()
        .and_then(|e| e.get("progress_percent"))
        .and_then(Value::as_u64);
    let serving_live = state
        .experience
        .as_ref()
        .and_then(|e| e.pointer("/serving/live"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let line = stage_rail_line(
        stage,
        pct,
        serving_live,
        area.width as usize,
        spinner,
        theme,
        true,
    );
    frame.render_widget(Paragraph::new(line), area);
}

fn draw_telemetry_strip(frame: &mut Frame, state: &WatchState, area: Rect, theme: &Theme) {
    let Some(t) = state.training.as_ref() else {
        return;
    };
    let serving_live = state
        .experience
        .as_ref()
        .and_then(|e| e.pointer("/serving/live"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let serving_latency = state
        .experience
        .as_ref()
        .and_then(|e| e.pointer("/serving/latency_ms"))
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n >= 0.0);

    let best_val = t
        .best_score()
        .map(fmt_score)
        .unwrap_or_else(|| "—".to_string());
    let base_val = t
        .baseline_score()
        .map(fmt_score)
        .unwrap_or_else(|| "—".to_string());
    let delta = t.best_delta();
    let (delta_val, delta_style) = match delta {
        Some(d) if d > 0.0 => (
            format!("{} vs current", fmt_signed(d)),
            theme.green().add_modifier(Modifier::BOLD),
        ),
        Some(d) => (format!("{} vs current", fmt_signed(d)), theme.amber()),
        None => ("—".to_string(), theme.dim()),
    };
    let iter_val = match (t.step, t.total_steps) {
        (Some(s), Some(ts)) if ts > 0 => format!("{s}/{ts}"),
        (Some(s), _) => fmt_compact_count(s),
        _ => match (t.round, t.total_rounds) {
            (Some(r), Some(tr)) if tr > 0 => format!("r{r}/{tr}"),
            (Some(r), _) => format!("r{r}"),
            _ => "—".to_string(),
        },
    };
    let iter_sub = t
        .episodes
        .map(|e| format!("{} eps", fmt_compact_count(e)))
        .or_else(|| t.rollouts.map(|r| format!("{} trials", fmt_compact_count(r))));

    let (fifth_label, fifth_val, fifth_style) = if serving_live {
        if let Some(ms) = serving_latency {
            (
                "SERVING LATENCY",
                fmt_latency_ms(ms),
                theme.green().add_modifier(Modifier::BOLD),
            )
        } else {
            (
                "SERVING",
                "LIVE".to_string(),
                theme.green().add_modifier(Modifier::BOLD),
            )
        }
    } else if !state.is_finished() {
        if let Some(eta) = t.eta_seconds.filter(|e| *e > 0.0) {
            ("ETA", fmt_duration_compact(eta), theme.ink())
        } else if let Some(rate) = t.episodes_per_sec.filter(|r| *r > 0.0) {
            (
                "SPEED",
                format!("{} trials/s", fmt_rate(rate)),
                theme.ink(),
            )
        } else {
            ("STATUS", "TRAINING".to_string(), theme.accent())
        }
    } else if let Some(rate) = t.episodes_per_sec.filter(|r| *r > 0.0) {
        (
            "SPEED",
            format!("{} trials/s", fmt_rate(rate)),
            theme.ink(),
        )
    } else {
        ("SERVING", "OFF".to_string(), theme.dim())
    };

    if area.height < 3 || area.width < 76 {
        // Compact single-row telemetry strip for narrow/short terminals.
        let mut parts: Vec<Vec<Span<'static>>> = vec![
            vec![
                Span::styled("BEST ", theme.dim()),
                Span::styled(best_val, theme.bold()),
            ],
            vec![
                Span::styled("CURRENT ", theme.dim()),
                Span::styled(base_val, theme.amber()),
            ],
            vec![Span::styled(delta_val, delta_style)],
            vec![Span::styled(iter_val, theme.ink())],
        ];
        if serving_live || serving_latency.is_some() {
            parts.push(vec![Span::styled(fifth_val, fifth_style)]);
        }
        let mut spans = Vec::new();
        let mut used = 0usize;
        let room = area.width as usize;
        for part in parts {
            let pw: usize = part.iter().map(|s| width(&s.content)).sum();
            let gap = if spans.is_empty() { 0 } else { 3 };
            if used + gap + pw > room {
                break;
            }
            if gap > 0 {
                spans.push(Span::styled(" │ ", theme.border()));
            }
            spans.extend(part);
            used += gap + pw;
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
        return;
    }

    let [rule_row, label_row, val_row] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(area);

    let cols = Layout::horizontal([
        Constraint::Ratio(1, 5),
        Constraint::Ratio(1, 5),
        Constraint::Ratio(1, 5),
        Constraint::Ratio(1, 5),
        Constraint::Ratio(1, 5),
    ])
    .split(label_row);
    let val_cols = Layout::horizontal([
        Constraint::Ratio(1, 5),
        Constraint::Ratio(1, 5),
        Constraint::Ratio(1, 5),
        Constraint::Ratio(1, 5),
        Constraint::Ratio(1, 5),
    ])
    .split(val_row);

    // Top hairline rule with vertical column registration ticks (`┬`).
    let mut rule_chars = vec!['─'; area.width as usize];
    for c in cols.iter().skip(1) {
        let rel = c.x.saturating_sub(rule_row.x) as usize;
        if let Some(slot) = rule_chars.get_mut(rel) {
            *slot = '┬';
        }
    }
    frame.render_widget(
        Paragraph::new(Line::styled(
            rule_chars.into_iter().collect::<String>(),
            theme.border(),
        )),
        rule_row,
    );

    let best_at = t
        .best
        .as_ref()
        .and_then(|b| b.step.or(b.round))
        .map(|at| format!(" @ {at}"));
    let cells: [(&str, Vec<Span<'static>>); 5] = [
        (
            "BEST SCORE",
            match best_at {
                Some(at) => vec![
                    Span::styled(best_val, theme.bold()),
                    Span::styled(at, theme.dim()),
                ],
                None => vec![Span::styled(best_val, theme.bold())],
            },
        ),
        ("CURRENT", vec![Span::styled(base_val, theme.amber())]),
        ("VS CURRENT", vec![Span::styled(delta_val, delta_style)]),
        (
            if t.step.is_some() {
                "ITERATION"
            } else {
                "ROUND"
            },
            match iter_sub {
                Some(sub) => vec![
                    Span::styled(iter_val, theme.ink()),
                    Span::styled(format!(" · {sub}"), theme.dim()),
                ],
                None => vec![Span::styled(iter_val, theme.ink())],
            },
        ),
        (fifth_label, vec![Span::styled(fifth_val, fifth_style)]),
    ];

    for (idx, (label, val_spans)) in cells.into_iter().enumerate() {
        let l_rect = cols[idx];
        let v_rect = val_cols[idx];
        let sep = if idx == 0 { "" } else { "│ " };
        let l_room = (l_rect.width as usize).saturating_sub(width(sep) + 1);
        let l_line = Line::from(vec![
            Span::styled(sep, theme.border()),
            Span::styled(clip(label, l_room), theme.dim()),
        ]);
        frame.render_widget(Paragraph::new(l_line), l_rect);

        let v_room = (v_rect.width as usize).saturating_sub(width(sep) + 1);
        let mut out_spans = vec![Span::styled(sep, theme.border())];
        let mut used = 0usize;
        for sp in val_spans {
            if used >= v_room {
                break;
            }
            let sw = width(&sp.content);
            if used + sw <= v_room {
                used += sw;
                out_spans.push(sp);
            } else {
                out_spans.push(Span::styled(clip(&sp.content, v_room - used), sp.style));
                break;
            }
        }
        frame.render_widget(Paragraph::new(Line::from(out_spans)), v_rect);
    }
}

fn draw_progress_bars(
    frame: &mut Frame,
    state: &WatchState,
    area: Rect,
    theme: &Theme,
    include_rate_and_eta: bool,
) {
    let total_w = area.width as usize;
    let training = state.training.as_ref();
    let stage = state
        .experience
        .as_ref()
        .and_then(|e| e.get("stage"))
        .and_then(Value::as_str)
        .unwrap_or("");

    // Progress bar: step X / Y, open-ended adaptive step X, or stage P%
    let (left1_label, left1_val, frac1, pct1) = match training
        .and_then(|t| t.step.zip(t.total_steps))
        .filter(|(_, total)| *total > 0)
    {
        Some((step, total)) => {
            let f = (step as f64 / total as f64).clamp(0.0, 1.0);
            let p = (f * 100.0).round() as u64;
            ("step  ", format!("{step} / {total}"), f, p.min(100))
        }
        None => {
            let p = state
                .experience
                .as_ref()
                .and_then(|e| e.get("progress_percent"))
                .and_then(Value::as_u64)
                .unwrap_or(0)
                .min(100);
            if let Some(step) = training.and_then(|t| t.step) {
                (
                    "step  ",
                    fmt_compact_count(step),
                    (p as f64 / 100.0).clamp(0.0, 1.0),
                    p,
                )
            } else {
                (
                    "stage ",
                    format!("{p}%"),
                    (p as f64 / 100.0).clamp(0.0, 1.0),
                    p,
                )
            }
        }
    };

    let mut right1_spans: Vec<Span<'static>> =
        vec![Span::styled(format!("{pct1:>3}%"), theme.faint())];
    if include_rate_and_eta {
        if let Some(rate) = training
            .and_then(|t| t.episodes_per_sec)
            .filter(|r| *r > 0.0)
        {
            right1_spans.push(Span::raw("   "));
            right1_spans.push(Span::styled(fmt_rate(rate), theme.ink()));
            right1_spans.push(Span::styled(" trials/s", theme.faint()));
        }
        if !state.is_finished() {
            if let Some(eta) = training.and_then(|t| t.eta_seconds).filter(|e| *e > 0.0) {
                right1_spans.push(Span::styled("  ·  ETA ", theme.dim()));
                right1_spans.push(Span::styled(fmt_duration_compact(eta), theme.ink()));
            }
        }
    }

    let left1_w = width(left1_label) + 1 + width(&left1_val);
    let right1_w: usize = right1_spans.iter().map(|s| width(&s.content)).sum();
    let bar_w = total_w.saturating_sub(left1_w + right1_w + 6);

    let bar1_color = stage_style(stage, theme);
    let row1_rect = Rect { height: 1, ..area };
    let mut r1 = vec![
        Span::styled(left1_label, theme.dim()),
        Span::raw(" "),
        Span::styled(left1_val, theme.ink()),
        Span::raw("   "),
    ];
    if bar_w >= 6 {
        r1.extend(thin_bar(frac1, bar_w, bar1_color, theme.track()));
        r1.push(Span::raw("   "));
    }
    r1.extend(right1_spans);
    frame.render_widget(Paragraph::new(Line::from(r1)), row1_rect);
}

fn draw_stats_row(frame: &mut Frame, state: &WatchState, area: Rect, theme: &Theme) {
    let mut parts: Vec<Vec<Span<'static>>> = Vec::new();
    if let Some(t) = &state.training {
        if let Some(phase) = t.phase.as_deref() {
            parts.push(vec![
                Span::styled("Mode ", theme.dim()),
                Span::styled(
                    format!("adaptive ({})", adaptive_phase_label(phase)),
                    theme.ink(),
                ),
            ]);
        }
        if let Some(episodes) = t.episodes {
            parts.push(vec![
                Span::styled("Episodes ", theme.dim()),
                Span::styled(fmt_compact_count(episodes), theme.ink()),
            ]);
        }
        if let Some(actors) = t.actors {
            parts.push(vec![
                Span::styled("Streams ", theme.dim()),
                Span::styled(fmt_compact_count(actors), theme.ink()),
            ]);
        }
        if let Some(rollouts) = t.rollouts {
            parts.push(vec![
                Span::styled("Trials ", theme.dim()),
                Span::styled(fmt_compact_count(rollouts), theme.ink()),
            ]);
        }
        if let Some(sims) = t.simulations {
            parts.push(vec![
                Span::styled("Decisions ", theme.dim()),
                Span::styled(fmt_compact_count(sims), theme.ink()),
            ]);
        }
        if let Some(rate) = t.episodes_per_sec.filter(|r| *r > 0.0) {
            parts.push(vec![
                Span::styled(fmt_rate(rate), theme.ink()),
                Span::styled(" trials/s", theme.dim()),
            ]);
        }
        if !state.is_finished() {
            if let Some(eta) = t.eta_seconds.filter(|e| *e > 0.0) {
                parts.push(vec![
                    Span::styled("ETA ", theme.dim()),
                    Span::styled(fmt_duration_compact(eta), theme.ink()),
                ]);
            }
        }
    }
    if let Some((today, week)) = state.token_summary {
        parts.push(vec![
            Span::styled("Tokens ", theme.dim()),
            Span::styled(
                format!(
                    "{} / 7d {}",
                    crate::output::format_tokens_compact(today),
                    crate::output::format_tokens_compact(week)
                ),
                theme.faint(),
            ),
        ]);
    }
    let mut spans = Vec::new();
    let mut used = 0usize;
    let room = area.width as usize;
    for part in parts {
        let pw: usize = part.iter().map(|s| width(&s.content)).sum();
        let gap = if spans.is_empty() { 0 } else { 3 };
        if used + gap + pw > room {
            break;
        }
        if gap > 0 {
            spans.push(Span::styled(" · ", theme.dim()));
        }
        spans.extend(part);
        used += gap + pw;
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn thin_bar(frac: f64, width: usize, fill_style: Style, track_style: Style) -> [Span<'static>; 2] {
    let filled = ((frac.clamp(0.0, 1.0)) * width as f64).round() as usize;
    let filled = filled.min(width);
    [
        Span::styled("━".repeat(filled), fill_style),
        Span::styled("─".repeat(width.saturating_sub(filled)), track_style),
    ]
}

fn panel_title(name: &str, theme: &Theme) -> Line<'static> {
    theme.eyebrow(name, false)
}

fn draw_score_chart(
    frame: &mut Frame,
    training: &TrainingMetrics,
    settled: bool,
    area: Rect,
    theme: &Theme,
) {
    let title_left = panel_title("Learning Curve", theme);
    let legend = build_legend(training, area.width.saturating_sub(24) as usize, theme);

    let mut block = Block::bordered()
        .border_type(BorderType::Plain)
        .border_style(theme.border())
        .title_top(title_left);
    if !legend.spans.is_empty() {
        block = block.title_top(legend.right_aligned());
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width < 12 || inner.height < 4 {
        return;
    }

    let mut y_vals: Vec<f64> = Vec::new();
    for pt in &training.points {
        if let Some(v) = pt.policy_score {
            y_vals.push(v);
        }
        if let Some(v) = pt.selection_score {
            y_vals.push(v);
        }
        if let Some(v) = pt.baseline_score {
            y_vals.push(v);
        }
    }
    if let Some(best) = training.best.as_ref().and_then(|b| b.score) {
        y_vals.push(best);
    }
    if y_vals.is_empty() {
        return;
    }
    let raw_min = y_vals.iter().copied().fold(f64::INFINITY, f64::min);
    let raw_max = y_vals.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let (y_min, y_max) = nice_y_bounds(raw_min, raw_max);

    let uses_step =
        training.points.iter().any(|p| p.step.is_some()) || training.total_steps.is_some();
    let x_of = |idx: usize, pt: &MetricPoint| -> f64 {
        if uses_step {
            pt.step.or(pt.round).unwrap_or(idx as u64) as f64
        } else {
            pt.round.unwrap_or(idx as u64) as f64
        }
    };
    let max_pt_x = training
        .points
        .iter()
        .enumerate()
        .map(|(i, p)| x_of(i, p))
        .fold(0.0_f64, f64::max);
    let x_min = 0.0_f64;
    let x_max = if uses_step {
        training
            .total_steps
            .map_or(max_pt_x, |t| (t as f64).max(max_pt_x))
    } else {
        training
            .total_rounds
            .map_or(max_pt_x, |t| (t as f64).max(max_pt_x))
    }
    .max(1.0);
    let x_axis_name = if uses_step { "ITERATION" } else { "ROUND" };

    let strip = detect_mini_strip(training, x_of);
    let strip_h = u16::from(strip.is_some() && inner.height >= 6);
    let axis_rule_h = u16::from(inner.height >= 7);
    let [plot_area, axis_rule_area, x_axis_area, strip_area] = Layout::vertical([
        Constraint::Min(2),
        Constraint::Length(axis_rule_h),
        Constraint::Length(1),
        Constraint::Length(strip_h),
    ])
    .areas(inner);

    let top_tick = fmt_axis(y_max);
    let upper_mid_tick = fmt_axis(y_min + (y_max - y_min) * (2.0 / 3.0));
    let lower_mid_tick = fmt_axis(y_min + (y_max - y_min) * (1.0 / 3.0));
    let mid_tick = fmt_axis((y_min + y_max) / 2.0);
    let bot_tick = fmt_axis(y_min);
    let label_w = [
        top_tick.len(),
        upper_mid_tick.len(),
        lower_mid_tick.len(),
        mid_tick.len(),
        bot_tick.len(),
        4,
    ]
    .into_iter()
    .max()
    .unwrap_or(4)
    .min(8);
    let axis_col = label_w + 2; // " <tick> " before "│"
    let gutter = axis_col + 1; // includes "│"
    let plot_cols = (plot_area.width as usize).saturating_sub(gutter);
    let plot_rows = plot_area.height as usize;
    if plot_cols < 4 || plot_rows < 2 {
        return;
    }

    let mut canvas = BrailleCanvas::new(plot_cols, plot_rows);
    let pw = canvas.pixel_w();
    let ph = canvas.pixel_h();
    let map_x = |x: f64| -> usize {
        let t = ((x - x_min) / (x_max - x_min)).clamp(0.0, 1.0);
        (t * (pw - 1) as f64).round() as usize
    };
    let map_y = |y: f64| -> usize {
        let norm = ((y - y_min) / (y_max - y_min)).clamp(0.0, 1.0);
        ((1.0 - norm) * (ph - 1) as f64).round() as usize
    };

    // Subtle 4-level (or 3-level on short screens) horizontal gridlines.
    let grid_rows: Vec<(usize, &str)> = if plot_rows >= 8 {
        let r1 = (plot_rows - 1) / 3;
        let r2 = ((plot_rows - 1) * 2) / 3;
        vec![
            (0, top_tick.as_str()),
            (r1, upper_mid_tick.as_str()),
            (r2, lower_mid_tick.as_str()),
            (plot_rows - 1, bot_tick.as_str()),
        ]
    } else if plot_rows >= 5 {
        vec![
            (0, top_tick.as_str()),
            (plot_rows / 2, mid_tick.as_str()),
            (plot_rows - 1, bot_tick.as_str()),
        ]
    } else {
        vec![(0, top_tick.as_str()), (plot_rows - 1, bot_tick.as_str())]
    };
    for &(row_idx, _) in &grid_rows {
        let py = (row_idx * 4 + 2).min(ph.saturating_sub(1));
        canvas.horizontal_dashed(py, Layer::Grid, 1, 4);
    }

    // Distinct dashed baseline reference line.
    let baseline_val = training.baseline_score();
    let base_py = baseline_val.map(map_y);
    if let Some(bpy) = base_py {
        canvas.horizontal_dashed(bpy, Layer::Baseline, 2, 4);
    }

    let selection_pts: Vec<(f64, f64)> = training
        .points
        .iter()
        .enumerate()
        .filter_map(|(i, p)| p.selection_score.map(|y| (x_of(i, p), y)))
        .collect();
    draw_series_smooth(
        &mut canvas,
        &selection_pts,
        x_min,
        x_max,
        y_min,
        y_max,
        None,
        false,
        true,
    );

    let policy_pts: Vec<(f64, f64)> = training
        .points
        .iter()
        .enumerate()
        .filter_map(|(i, p)| p.policy_score.map(|y| (x_of(i, p), y)))
        .collect();
    draw_series_smooth(
        &mut canvas,
        &policy_pts,
        x_min,
        x_max,
        y_min,
        y_max,
        base_py,
        true,
        false,
    );

    // Peak checkpoint marker + subtle vertical registration stem down to baseline.
    let mut best_cell: Option<(usize, usize)> = None;
    if let Some(score) = training.best_score() {
        let best_x = training
            .best
            .as_ref()
            .and_then(|b| {
                if uses_step {
                    b.step.or(b.round)
                } else {
                    b.round.or(b.step)
                }
            })
            .map(|v| v as f64)
            .or_else(|| {
                policy_pts
                    .iter()
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(x, _)| *x)
            });
        if let Some(bx) = best_x {
            let bpx = map_x(bx);
            let bpy = map_y(score);
            if let Some(ref_py) = base_py {
                if bpy < ref_py {
                    canvas.vertical_stem(bpx, bpy.saturating_add(1), ref_py);
                }
            } else if bpy + 2 < ph {
                canvas.vertical_stem(bpx, bpy.saturating_add(1), ph - 1);
            }
            best_cell = Some(canvas.mark_best(bpx, bpy, theme));
        }
    }

    // Live current point indicator (`◉` while active, `●` when settled) when distinct from peak.
    if let Some(&(lx, ly)) = policy_pts.last() {
        let lpx = map_x(lx);
        let lpy = map_y(ly);
        let live_ch = if settled { '●' } else { '◉' };
        let live_style = if baseline_val.is_some_and(|b| ly > b) {
            theme.green().add_modifier(Modifier::BOLD)
        } else {
            theme.accent().add_modifier(Modifier::BOLD)
        };
        canvas.mark_live(lpx, lpy, live_ch, live_style);
    }

    // Inline `BASELINE <val>` label avoiding policy curve and markers.
    if let (Some(base), Some(bpy)) = (baseline_val, base_py) {
        let tag = format!(" CURRENT {} ", fmt_score(base));
        canvas.draw_label_right_avoiding(bpy / 4, &tag, theme.amber());
    }

    // Compact peak delta callout when superhuman and space permits.
    if let (Some((bcx, bcy)), Some(delta)) = (best_cell, training.best_delta()) {
        if delta > 0.0 && plot_cols >= 32 {
            let callout = format!(" {} ", fmt_signed(delta));
            canvas.draw_callout_near(
                bcx,
                bcy,
                &callout,
                theme.green().add_modifier(Modifier::BOLD),
            );
        }
    }

    let braille_lines = canvas.into_lines(theme);
    let mut combined: Vec<Line<'static>> = Vec::with_capacity(plot_rows);
    for (row_idx, braille_line) in braille_lines.into_iter().enumerate() {
        let maybe_tick = grid_rows
            .iter()
            .find_map(|&(r, label)| (r == row_idx).then_some(label));
        let tick = maybe_tick.unwrap_or("");
        let axis_glyph = if maybe_tick.is_some() { "┤" } else { "│" };
        let mut spans = Vec::with_capacity(braille_line.spans.len() + 2);
        spans.push(Span::styled(format!(" {:>label_w$} ", tick), theme.dim()));
        spans.push(Span::styled(axis_glyph, theme.border_strong()));
        spans.extend(braille_line.spans);
        combined.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(combined), plot_area);

    if axis_rule_h > 0 {
        let rule = build_axis_rule(axis_col, plot_cols, x_min, x_max, theme);
        frame.render_widget(Paragraph::new(rule), axis_rule_area);
    }

    let x_row = build_axis_row(gutter, plot_cols, x_min, x_max, x_axis_name, theme);
    frame.render_widget(Paragraph::new(x_row), x_axis_area);

    if let (Some(strip), true) = (strip, strip_h > 0) {
        draw_mini_strip(
            frame, &strip, strip_area, label_w, plot_cols, x_min, x_max, theme,
        );
    }
}

fn nice_step(range: f64, target_steps: f64) -> f64 {
    let rough = (range / target_steps).max(1e-9);
    let exp = rough.log10().floor();
    let base = 10.0_f64.powf(exp);
    let frac = rough / base;
    let nice = if frac <= 1.0 {
        1.0
    } else if frac <= 2.0 {
        2.0
    } else if frac <= 2.5 {
        2.5
    } else if frac <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice * base
}

fn nice_y_bounds(raw_min: f64, raw_max: f64) -> (f64, f64) {
    let span = raw_max - raw_min;
    if span.abs() < 1e-9 {
        let pad = raw_max.abs().max(1.0) * 0.1;
        let step = nice_step(pad * 2.0, 2.0);
        let lo = ((raw_min - pad) / step).floor() * step;
        let hi = ((raw_max + pad) / step).ceil() * step;
        return (lo, hi);
    }
    let step = nice_step(span, 7.5);
    let mut lo = (raw_min / step).floor() * step;
    let mut hi = (raw_max / step).ceil() * step;
    if raw_min - lo < step * 0.05 {
        lo -= step;
    }
    if hi - raw_max < step * 0.05 {
        hi += step;
    }
    let steps = ((hi - lo) / step).round().max(0.0) as u64;
    let rem = steps % 3;
    if rem != 0 {
        hi += step * (3 - rem) as f64;
    }
    (lo, hi)
}

/// Fritsch-Carlson monotonic cubic Hermite tangents (clamped so splines never overshoot).
fn monotonic_tangents(pts: &[(f64, f64)]) -> Vec<f64> {
    let n = pts.len();
    if n < 2 {
        return vec![0.0; n];
    }
    let mut d = vec![0.0; n - 1];
    let mut h = vec![0.0; n - 1];
    for i in 0..n - 1 {
        let dx = pts[i + 1].0 - pts[i].0;
        h[i] = dx;
        d[i] = if dx.abs() < 1e-12 {
            0.0
        } else {
            (pts[i + 1].1 - pts[i].1) / dx
        };
    }
    let mut m = vec![0.0; n];
    m[0] = d[0];
    m[n - 1] = d[n - 2];
    for i in 1..n - 1 {
        if d[i - 1] * d[i] <= 0.0 {
            m[i] = 0.0;
        } else {
            let w1 = 2.0 * h[i] + h[i - 1];
            let w2 = h[i] + 2.0 * h[i - 1];
            m[i] = (w1 + w2) / (w1 / d[i - 1] + w2 / d[i]);
        }
    }
    for i in 0..n - 1 {
        if d[i].abs() < 1e-12 {
            m[i] = 0.0;
            m[i + 1] = 0.0;
        } else {
            let a = m[i] / d[i];
            let b = m[i + 1] / d[i];
            let r = a * a + b * b;
            if r > 9.0 {
                let t = 3.0 / r.sqrt();
                m[i] = t * a * d[i];
                m[i + 1] = t * b * d[i];
            }
        }
    }
    m
}

#[allow(clippy::too_many_arguments)]
fn draw_series_smooth(
    canvas: &mut BrailleCanvas,
    pts: &[(f64, f64)],
    x_min: f64,
    x_max: f64,
    y_min: f64,
    y_max: f64,
    split_base_py: Option<usize>,
    shade_under: bool,
    is_selection: bool,
) {
    if pts.is_empty() {
        return;
    }
    let pw = canvas.pixel_w();
    let ph = canvas.pixel_h();
    if pw == 0 || ph == 0 {
        return;
    }
    let x_span = (x_max - x_min).max(1e-9);
    let y_span = (y_max - y_min).max(1e-9);
    let map_x = |x: f64| -> usize {
        let t = ((x - x_min) / x_span).clamp(0.0, 1.0);
        (t * pw.saturating_sub(1) as f64).round() as usize
    };
    let map_y = |y: f64| -> usize {
        let norm = ((y - y_min) / y_span).clamp(0.0, 1.0);
        ((1.0 - norm) * ph.saturating_sub(1) as f64).round() as usize
    };
    let pick_layer = |py: usize| -> Layer {
        if is_selection {
            Layer::Selection
        } else if split_base_py.is_some_and(|bpy| py < bpy) {
            Layer::PolicyAbove
        } else {
            Layer::PolicyBelow
        }
    };

    if pts.len() == 1 {
        let py = map_y(pts[0].1);
        canvas.set(map_x(pts[0].0), py, pick_layer(py));
        return;
    }

    let mut sorted: Vec<(f64, f64)> = pts.to_vec();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Collapse duplicate x coordinates by keeping the latest value.
    let mut dedup: Vec<(f64, f64)> = Vec::with_capacity(sorted.len());
    for (x, y) in sorted {
        if let Some(last) = dedup.last_mut() {
            if (last.0 - x).abs() < 1e-12 {
                last.1 = y;
                continue;
            }
        }
        dedup.push((x, y));
    }
    if dedup.len() == 1 {
        let py = map_y(dedup[0].1);
        canvas.set(map_x(dedup[0].0), py, pick_layer(py));
        return;
    }

    let tangents = monotonic_tangents(&dedup);
    let px_start = map_x(dedup[0].0);
    let px_end = map_x(dedup[dedup.len() - 1].0);
    if px_start == px_end {
        for &(_, y) in &dedup {
            let py = map_y(y);
            canvas.set(px_start, py, pick_layer(py));
        }
        return;
    }

    let denom = pw.saturating_sub(1).max(1) as f64;
    let mut seg = 0usize;
    let mut prev_py: Option<usize> = None;

    for px in px_start..=px_end {
        let x = if px == px_start {
            dedup[0].0
        } else if px == px_end {
            dedup[dedup.len() - 1].0
        } else {
            x_min + (px as f64 / denom) * x_span
        };
        while seg + 1 < dedup.len() - 1 && dedup[seg + 1].0 < x {
            seg += 1;
        }
        let (x0, y0) = dedup[seg];
        let (x1, y1) = dedup[seg + 1];
        let dx = x1 - x0;
        let y = if dx.abs() < 1e-12 {
            y1
        } else {
            let t = ((x - x0) / dx).clamp(0.0, 1.0);
            let t2 = t * t;
            let t3 = t2 * t;
            let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
            let h10 = t3 - 2.0 * t2 + t;
            let h01 = -2.0 * t3 + 3.0 * t2;
            let h11 = t3 - t2;
            h00 * y0 + h10 * dx * tangents[seg] + h01 * y1 + h11 * dx * tangents[seg + 1]
        };
        let py = map_y(y);

        if let Some(p0) = prev_py.filter(|p0| p0.abs_diff(py) > 1) {
            let mid = (p0 + py) / 2;
            let (lo1, hi1) = if p0 < mid { (p0, mid) } else { (mid, p0) };
            for yy in lo1..=hi1 {
                canvas.set(px.saturating_sub(1), yy, pick_layer(yy));
            }
            let (lo2, hi2) = if mid < py { (mid, py) } else { (py, mid) };
            for yy in lo2..=hi2 {
                canvas.set(px, yy, pick_layer(yy));
            }
        }
        canvas.set(px, py, pick_layer(py));
        // Subtle 2-subpixel thickening on the primary policy curve so it reads crisp and bold.
        if shade_under && py + 1 < ph {
            canvas.set(px, py + 1, pick_layer(py + 1));
        }
        if shade_under {
            match split_base_py {
                Some(bpy) if py < bpy => {
                    // Superhuman zone: soft emerald fill between the curve and the baseline.
                    for yy in (py + 2)..bpy {
                        if (px + yy).is_multiple_of(2) && yy.is_multiple_of(2) {
                            canvas.set(px, yy, Layer::FillAbove);
                        }
                    }
                }
                _ => {
                    // Below baseline (or no baseline): sparse warm tint beneath curve.
                    for yy in (py + 2)..ph {
                        if (px + yy).is_multiple_of(4) && yy.is_multiple_of(2) {
                            canvas.set(px, yy, Layer::FillBelow);
                        }
                    }
                }
            }
        }
        prev_py = Some(py);
    }
}

fn build_legend(training: &TrainingMetrics, max_width: usize, theme: &Theme) -> Line<'static> {
    let policy = training.latest_policy_score();
    let selection = training.points.iter().rev().find_map(|p| p.selection_score);
    let base = training.baseline_score();
    let best = training.best_score().map(|score| {
        (
            score,
            training.best_delta(),
            training.best.as_ref().and_then(|b| b.step.or(b.round)),
        )
    });
    let superhuman = training.is_superhuman();

    struct Item {
        priority: u8,
        spans: Vec<Span<'static>>,
        w: usize,
    }
    let mut items = Vec::new();
    if let Some(val) = policy {
        let p_style = if superhuman && base.is_some_and(|b| val > b) {
            theme.green()
        } else {
            theme.accent()
        };
        let spans = vec![
            Span::styled("━ ", p_style),
            Span::styled("policy ", theme.faint()),
            Span::styled(fmt_score(val), theme.ink()),
        ];
        let w = spans.iter().map(|s| width(&s.content)).sum();
        items.push(Item {
            priority: 3,
            spans,
            w,
        });
    }
    if superhuman && base.is_some() {
        let spans = vec![
            Span::styled("░ ", theme.fill_above()),
            Span::styled("above current", theme.green()),
        ];
        let w = spans.iter().map(|s| width(&s.content)).sum();
        items.push(Item {
            priority: 2,
            spans,
            w,
        });
    }
    if let Some(val) = selection {
        let spans = vec![
            Span::styled("─ ", theme.orange()),
            Span::styled("selection ", theme.faint()),
            Span::styled(fmt_score(val), theme.ink()),
        ];
        let w = spans.iter().map(|s| width(&s.content)).sum();
        items.push(Item {
            priority: 0,
            spans,
            w,
        });
    }
    if let Some(val) = base {
        let spans = vec![
            Span::styled("┄ ", theme.amber()),
            Span::styled("current ", theme.faint()),
            Span::styled(fmt_score(val), theme.faint()),
        ];
        let w = spans.iter().map(|s| width(&s.content)).sum();
        items.push(Item {
            priority: 1,
            spans,
            w,
        });
    }
    if let Some((val, diff, at)) = best {
        let mut spans = vec![
            Span::styled("◆ ", theme.green()),
            Span::styled("best ", theme.faint()),
            Span::styled(fmt_score(val), theme.ink()),
        ];
        if let Some(d) = diff {
            spans.push(Span::styled(
                format!(" ({} vs current)", fmt_signed(d)),
                if d > 0.0 {
                    theme.green()
                } else {
                    theme.amber()
                },
            ));
        }
        if let Some(at) = at {
            spans.push(Span::styled(format!(" @ {at}"), theme.dim()));
        }
        let w = spans.iter().map(|s| width(&s.content)).sum();
        items.push(Item {
            priority: 2,
            spans,
            w,
        });
    }

    let mut active = vec![true; items.len()];
    let total_width = |active: &[bool]| -> usize {
        let count = active.iter().filter(|a| **a).count();
        if count == 0 {
            return 0;
        }
        let body: usize = items
            .iter()
            .zip(active)
            .filter(|(_, a)| **a)
            .map(|(it, _)| it.w)
            .sum();
        body + (count - 1) * 2 + 2
    };

    for drop_prio in 0..=3u8 {
        if total_width(&active) <= max_width {
            break;
        }
        for (idx, it) in items.iter().enumerate() {
            if it.priority == drop_prio {
                active[idx] = false;
            }
        }
    }

    let mut spans = Vec::new();
    for (it, on) in items.into_iter().zip(active) {
        if !on {
            continue;
        }
        if spans.is_empty() {
            spans.push(Span::raw(" "));
        } else {
            spans.push(Span::raw("  "));
        }
        spans.extend(it.spans);
    }
    if !spans.is_empty() {
        spans.push(Span::raw(" "));
    }
    Line::from(spans)
}

fn build_axis_rule(
    axis_col: usize,
    plot_cols: usize,
    x_min: f64,
    x_max: f64,
    theme: &Theme,
) -> Line<'static> {
    let mut rule = vec!['─'; plot_cols];
    if plot_cols >= 2 {
        rule[0] = '┬';
        rule[plot_cols - 1] = '┬';
    }
    if plot_cols >= 28 && x_min == 0.0 && x_max.round() >= 4.0 {
        rule[plot_cols / 2] = '┬';
    }
    if plot_cols >= 56 && x_min == 0.0 && x_max.round() >= 8.0 {
        rule[plot_cols / 4] = '┬';
        rule[plot_cols * 3 / 4] = '┬';
    }
    Line::from(vec![
        Span::raw(" ".repeat(axis_col)),
        Span::styled("└", theme.border_strong()),
        Span::styled(rule.into_iter().collect::<String>(), theme.border_strong()),
    ])
}

fn build_axis_row(
    gutter: usize,
    plot_cols: usize,
    x_min: f64,
    x_max: f64,
    center_label: &str,
    theme: &Theme,
) -> Line<'static> {
    let left = format!("{}", x_min.round() as u64);
    let right = format!("{}", x_max.round() as u64);
    let mut row = vec![' '; plot_cols];

    let place = |buf: &mut [char], start: usize, text: &str| {
        for (i, ch) in text.chars().enumerate() {
            if let Some(slot) = buf.get_mut(start + i) {
                *slot = ch;
            }
        }
    };

    let left_w = left.chars().count();
    let right_w = right.chars().count();
    let center_w = center_label.chars().count();

    place(&mut row, 0, &left);
    if right_w <= plot_cols {
        place(&mut row, plot_cols.saturating_sub(right_w), &right);
    }

    if left_w + center_w + right_w + 4 <= plot_cols {
        let center_start = plot_cols.saturating_sub(center_w) / 2;
        place(&mut row, center_start, center_label);

        let total = x_max.round() as u64;
        if plot_cols >= 56 && x_min == 0.0 && total >= 8 {
            let q1 = format!("{}", (x_max * 0.25).round() as u64);
            let q3 = format!("{}", (x_max * 0.75).round() as u64);
            let q1_w = q1.chars().count();
            let q3_w = q3.chars().count();
            let q1_pos = (plot_cols / 4).saturating_sub(q1_w / 2);
            let q3_pos = (plot_cols * 3 / 4).saturating_sub(q3_w / 2);
            if q1_pos > left_w + 2 && q1_pos + q1_w + 2 < center_start {
                place(&mut row, q1_pos, &q1);
            }
            if q3_pos > center_start + center_w + 2
                && q3_pos + q3_w + 2 < plot_cols.saturating_sub(right_w)
            {
                place(&mut row, q3_pos, &q3);
            }
        }
    }

    let axis_text: String = row.into_iter().collect();
    Line::from(vec![
        Span::raw(" ".repeat(gutter)),
        Span::styled(axis_text, theme.dim()),
    ])
}

struct MiniStrip {
    label: &'static str,
    points: Vec<(f64, f64)>,
    right_label: String,
    floor: f64,
}

fn detect_mini_strip(
    training: &TrainingMetrics,
    x_of: impl Fn(usize, &MetricPoint) -> f64,
) -> Option<MiniStrip> {
    let eps_pts: Vec<(f64, f64)> = training
        .points
        .iter()
        .enumerate()
        .filter_map(|(i, p)| p.episodes_per_sec.map(|v| (x_of(i, p), v)))
        .collect();
    if eps_pts.iter().any(|(_, v)| *v > 0.0) {
        let latest = training
            .episodes_per_sec
            .filter(|v| *v > 0.0)
            .or_else(|| {
                eps_pts
                    .iter()
                    .rev()
                    .find(|(_, v)| *v > 0.0)
                    .map(|(_, v)| *v)
            })
            .unwrap_or(0.0);
        let min_pos = eps_pts
            .iter()
            .filter_map(|(_, v)| (*v > 0.0).then_some(*v))
            .fold(f64::INFINITY, f64::min);
        let max_pos = eps_pts.iter().map(|(_, v)| *v).fold(0.0_f64, f64::max);
        let floor = if min_pos.is_finite() && max_pos > min_pos * 1.02 {
            (min_pos * 0.80).floor()
        } else {
            0.0
        };
        return Some(MiniStrip {
            label: "trials/s",
            points: eps_pts,
            right_label: format!("{} trials/s", fmt_rate(latest)),
            floor,
        });
    }

    let diff_pts: Vec<(f64, f64)> = training
        .points
        .iter()
        .enumerate()
        .filter_map(|(i, p)| p.difference.map(|v| (x_of(i, p), v)))
        .collect();
    if !diff_pts.is_empty() {
        let latest = diff_pts.last().map_or(0.0, |(_, v)| *v);
        let min_v = diff_pts.iter().map(|(_, v)| *v).fold(0.0_f64, f64::min);
        return Some(MiniStrip {
            label: "gain",
            points: diff_pts,
            right_label: fmt_signed(latest),
            floor: min_v,
        });
    }

    None
}

#[allow(clippy::too_many_arguments)]
fn draw_mini_strip(
    frame: &mut Frame,
    strip: &MiniStrip,
    area: Rect,
    label_w: usize,
    plot_cols: usize,
    x_min: f64,
    x_max: f64,
    theme: &Theme,
) {
    let right_w = width(&strip.right_label);
    let bar_cols = plot_cols.saturating_sub(right_w + 2);
    if bar_cols < 4 {
        return;
    }
    let max_val = strip
        .points
        .iter()
        .map(|(_, v)| *v)
        .fold(strip.floor, f64::max);
    let span = (max_val - strip.floor).max(1e-9);
    let last_x = strip.points.last().map_or(x_min, |(x, _)| *x);

    let mut bars = String::with_capacity(bar_cols);
    for col in 0..bar_cols {
        let frac = if bar_cols > 1 {
            col as f64 / (bar_cols - 1) as f64
        } else {
            0.0
        };
        let target_x = x_min + frac * (x_max - x_min);
        if target_x > last_x + 1e-6 {
            bars.push(' ');
            continue;
        }
        let val = strip
            .points
            .iter()
            .min_by(|a, b| (a.0 - target_x).abs().total_cmp(&(b.0 - target_x).abs()))
            .map_or(strip.floor, |(_, v)| *v);
        let norm = ((val - strip.floor) / span).clamp(0.0, 1.0);
        if norm <= 0.0 && strip.floor == 0.0 && val == 0.0 {
            bars.push('▁');
        } else {
            let idx = (norm * (MINI_BARS.len() - 1) as f64).round() as usize;
            bars.push(MINI_BARS[idx.min(MINI_BARS.len() - 1)]);
        }
    }

    let strip_style = if strip.label == "gain" && strip.right_label.starts_with('+') {
        theme.green()
    } else {
        theme.border_strong()
    };
    let line = Line::from(vec![
        Span::styled(format!(" {:>label_w$} ", strip.label), theme.dim()),
        Span::styled("│", theme.border_strong()),
        Span::styled(bars, strip_style),
        Span::raw("  "),
        Span::styled(strip.right_label.clone(), theme.faint()),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn draw_bottom_split(frame: &mut Frame, state: &WatchState, area: Rect, theme: &Theme) {
    let ckpt_w = (area.width * 34 / 100)
        .clamp(26, 38)
        .min(area.width.saturating_sub(24));
    let [left, _, right] = Layout::horizontal([
        Constraint::Length(ckpt_w),
        Constraint::Length(1),
        Constraint::Min(18),
    ])
    .areas(area);

    draw_checkpoints_box(frame, state, left, theme);
    draw_events_box(frame, state, right, theme);
}

fn draw_checkpoints_box(frame: &mut Frame, state: &WatchState, area: Rect, theme: &Theme) {
    let block = Block::bordered()
        .border_type(BorderType::Plain)
        .border_style(theme.border())
        .title_top(panel_title("Saved versions", theme));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 || inner.width < 10 {
        return;
    }

    let ckpts = state
        .training
        .as_ref()
        .map_or(&[][..], |t| t.checkpoints.as_slice());
    if ckpts.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::raw(" "),
                Span::styled("No saved versions yet", theme.dim()),
            ])),
            inner,
        );
        return;
    }

    let show_diff = inner.width >= 26 && ckpts.iter().any(|c| c.difference.is_some());
    let mut lines = Vec::new();
    let header = if show_diff {
        format!(" {:>5}  {:>8}  {:>10}", "iter", "score", "vs current")
    } else {
        format!(" {:>6}  {:>9}", "iter", "score")
    };
    lines.push(Line::styled(
        clip(&header, inner.width as usize),
        theme.dim(),
    ));

    let use_fixed_tenths = ckpts
        .iter()
        .any(|c| c.score.is_some_and(|s| s.abs() >= 10.0 && s.abs() < 1000.0));
    let max_rows = inner.height.saturating_sub(1) as usize;
    let start = ckpts.len().saturating_sub(max_rows);
    for row in &ckpts[start..] {
        let id = row
            .step
            .map(|s| s.to_string())
            .or_else(|| row.round.map(|r| format!("r{r}")))
            .or_else(|| row.name.clone())
            .unwrap_or_else(|| "-".to_string());
        let score = row.score.map(fmt_score).unwrap_or_else(|| "-".to_string());
        let mut spans = if show_diff {
            let diff_str = row
                .difference
                .map(|d| {
                    if use_fixed_tenths && d.abs() < 1000.0 {
                        if d > 0.0 {
                            format!("+{d:.1}")
                        } else if d < 0.0 {
                            format!("{d:.1}")
                        } else {
                            "0.0".to_string()
                        }
                    } else {
                        fmt_signed(d)
                    }
                })
                .unwrap_or_else(|| "-".to_string());
            let diff_style = if row.best {
                theme.green()
            } else if row.difference.is_some_and(|d| d > 0.0) {
                theme.ink()
            } else {
                theme.faint()
            };
            vec![
                Span::styled(format!(" {:>5}  ", clip(&id, 5)), theme.faint()),
                Span::styled(
                    format!("{:>8}  ", clip(&score, 8)),
                    if row.best { theme.bold() } else { theme.ink() },
                ),
                Span::styled(format!("{:>8}", clip(&diff_str, 8)), diff_style),
            ]
        } else {
            vec![
                Span::styled(format!(" {:>6}  ", clip(&id, 6)), theme.faint()),
                Span::styled(
                    format!("{:>9}", clip(&score, 9)),
                    if row.best { theme.bold() } else { theme.ink() },
                ),
            ]
        };
        if row.best {
            spans.push(Span::styled(" ◆", theme.green()));
        }
        lines.push(Line::from(spans));
    }

    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_events_box(frame: &mut Frame, state: &WatchState, area: Rect, theme: &Theme) {
    let block = Block::bordered()
        .border_type(BorderType::Plain)
        .border_style(theme.border())
        .title_top(panel_title("Events", theme));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 || inner.width < 10 {
        return;
    }

    let entries = collect_event_lines(state);
    if entries.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::raw(" "),
                Span::styled("Waiting for events…", theme.dim()),
            ])),
            inner,
        );
        return;
    }

    let max_rows = inner.height as usize;
    let start = entries.len().saturating_sub(max_rows);
    let mut lines = Vec::new();
    for (ts, msg) in &entries[start..] {
        let prefix_w = 1 + width(ts) + 2;
        let msg_room = (inner.width as usize).saturating_sub(prefix_w + 1);
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled(ts.clone(), theme.dim()),
            Span::raw("  "),
            Span::styled(clip(msg, msg_room), theme.ink()),
        ]));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_learned_box(frame: &mut Frame, state: &WatchState, area: Rect, theme: &Theme) {
    let Some(items) = state
        .training
        .as_ref()
        .map(|t| t.learned.as_slice())
        .filter(|l| !l.is_empty())
    else {
        return;
    };
    let block = Block::bordered()
        .border_type(BorderType::Plain)
        .border_style(theme.border())
        .title_top(panel_title("Learned", theme));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 || inner.width < 10 {
        return;
    }
    let room = (inner.width as usize).saturating_sub(4);
    let lines: Vec<Line<'static>> = items
        .iter()
        .take(inner.height as usize)
        .map(|item| {
            Line::from(vec![
                Span::styled(" • ", theme.green()),
                Span::styled(clip(item, room), theme.ink()),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_status_card(
    frame: &mut Frame,
    state: &WatchState,
    area: Rect,
    theme: &Theme,
    spinner: &str,
) {
    let block = Block::bordered()
        .border_type(BorderType::Plain)
        .border_style(theme.border())
        .title_top(panel_title("Status", theme));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines: Vec<Line<'static>> = Vec::new();
    if let Some(exp) = &state.experience {
        let stage = cell(exp.get("stage"), "setting_up");
        let label = exp_stage_label(&stage);
        let active = matches!(stage.as_str(), "setting_up" | "training" | "updating");
        let pill = stage_style(&stage, theme);
        lines.push(Line::from(vec![
            Span::styled(
                if active && !state.ended {
                    format!("{spinner} ")
                } else {
                    "● ".to_string()
                },
                pill,
            ),
            Span::styled(label.to_string(), pill.add_modifier(Modifier::BOLD)),
        ]));
        if let Some(pct) = exp.get("progress_percent").and_then(Value::as_u64) {
            let pct = pct.min(100) as usize;
            let bar_w = (inner.width as usize).saturating_sub(10).clamp(10, 44);
            let filled = pct * bar_w / 100;
            lines.push(Line::from(vec![
                Span::styled("━".repeat(filled), pill),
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
        let pill = match status.as_str() {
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
                pill,
            ),
            Span::styled(label, pill.add_modifier(Modifier::BOLD)),
        ]));
        let pct = percent(run) as usize;
        let bar_w = (inner.width as usize).saturating_sub(10).clamp(10, 44);
        let filled = pct * bar_w / 100;
        lines.push(Line::from(vec![
            Span::styled("━".repeat(filled), pill),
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
        .border_type(BorderType::Plain)
        .border_style(theme.amber())
        .title_top(theme.eyebrow("Needs input", true));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines: Vec<Line<'static>> = questions
        .iter()
        .enumerate()
        .map(|(i, q)| {
            Line::from(vec![
                Span::styled(format!(" {}. ", i + 1), theme.amber()),
                Span::styled(q.clone(), theme.ink()),
            ])
        })
        .collect();
    if state.is_experience() && inner.height > lines.len() as u16 + 1 {
        lines.push(Line::raw(""));
        lines.push(Line::styled(
            format!(
                " Answer with: spine experience update {} --kind answer -m \"...\"",
                state.target_id
            ),
            theme.faint(),
        ));
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
}

fn draw_journal(frame: &mut Frame, state: &WatchState, area: Rect, theme: &Theme) {
    let block = Block::bordered()
        .border_type(BorderType::Plain)
        .border_style(theme.border())
        .title_top(panel_title("Update journal", theme));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let lines = build_journal_lines(state, theme);
    if lines.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::styled(
                " Updates and milestones will appear here in plain language.",
                theme.dim(),
            ))
            .wrap(Wrap { trim: true }),
            inner,
        );
    } else {
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
    }
}

fn build_journal_lines(state: &WatchState, theme: &Theme) -> Vec<Line<'static>> {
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
                Span::styled(format!(" {when}  "), theme.dim()),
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
                    Span::styled(format!(" {when}  "), theme.dim()),
                    Span::styled(summary, theme.ink()),
                ]));
            }
        }
    } else if let Some(run) = &state.run {
        if let Some(stages) = run.get("stages").and_then(Value::as_array) {
            for stage in stages {
                let raw_name = cell(stage.get("stage").or_else(|| stage.get("name")), "");
                let name = run_stage_label(&raw_name);
                let when = short_time(&cell(
                    stage
                        .get("at")
                        .or_else(|| stage.get("finished_at"))
                        .or_else(|| stage.get("started_at")),
                    "",
                ));
                if !name.is_empty() {
                    lines.push(Line::from(vec![
                        Span::styled(format!(" {when}  "), theme.dim()),
                        Span::styled(name.to_string(), theme.ink()),
                    ]));
                }
            }
        }
    }
    lines
}

fn draw_footer(frame: &mut Frame, state: &WatchState, area: Rect, theme: &Theme, spinner: &str) {
    let right = if state.error.is_some() {
        Line::from(vec![
            Span::styled("● ", theme.red()),
            Span::styled("disconnected", theme.faint()),
        ])
        .right_aligned()
    } else if let Some(exp) = &state.experience {
        let stage = cell(exp.get("stage"), "training");
        let serving_live = exp
            .pointer("/serving/live")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let (style, label) = if serving_live && stage == "ready" {
            (theme.green(), "serving")
        } else {
            match stage.as_str() {
                "ready" => (theme.green(), "ready"),
                "needs_input" => (theme.amber(), "needs input"),
                "paused" => (theme.faint(), "paused"),
                "archived" => (theme.faint(), "archived"),
                "error" => (theme.red(), "error"),
                _ => (theme.green(), "live"),
            }
        };
        Line::from(vec![
            Span::styled("▪ ", style),
            Span::styled(label, theme.faint()),
        ])
        .right_aligned()
    } else {
        let status = state
            .run
            .as_ref()
            .and_then(|r| r.get("status"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let (style, label) = match status {
            "succeeded" => (theme.green(), "finished"),
            "failed" => (theme.red(), "failed"),
            "cancelled" => (theme.amber(), "cancelled"),
            _ => (theme.green(), "live"),
        };
        Line::from(vec![
            Span::styled("▪ ", style),
            Span::styled(label, theme.faint()),
        ])
        .right_aligned()
    };

    let left = match &state.cancel {
        CancelPrompt::Confirming => {
            let prompt = if state.is_experience() {
                format!("Pause {}?  ", state.target_id)
            } else {
                format!("Cancel {}?  ", state.target_id)
            };
            Line::from(vec![
                Span::styled(prompt, theme.amber()),
                Span::styled("y", theme.bold()),
                Span::styled(" confirm   ", theme.faint()),
                Span::styled("n", theme.bold()),
                Span::styled(" keep running", theme.faint()),
            ])
        }
        CancelPrompt::Sending => Line::from(vec![
            Span::styled(format!("{spinner} "), theme.accent()),
            Span::styled(
                if state.is_experience() {
                    "Pausing experience…"
                } else {
                    "Requesting cancellation…"
                },
                theme.faint(),
            ),
        ]),
        CancelPrompt::Notice { text, error } => Line::from(vec![
            Span::styled(
                text.clone(),
                if *error { theme.red() } else { theme.amber() },
            ),
            Span::styled("  · any key", theme.dim()),
        ]),
        CancelPrompt::None => {
            let keys: Vec<(&str, &str)> = if state.is_finished() {
                if state.standalone {
                    vec![("q / Enter", "close"), ("l", "details"), ("?", "help")]
                } else {
                    vec![("q", "back"), ("l", "details"), ("?", "help")]
                }
            } else {
                vec![
                    ("q", "detach"),
                    ("c", "cancel"),
                    ("l", "logs"),
                    ("?", "help"),
                ]
            };
            let mut spans = Vec::new();
            for (idx, (k, label)) in keys.into_iter().enumerate() {
                if idx > 0 {
                    spans.push(Span::styled("  │  ", theme.dim()));
                }
                spans.push(Span::styled(k, theme.bold()));
                spans.push(Span::raw(" "));
                spans.push(Span::styled(label, theme.dim()));
            }
            Line::from(spans)
        }
    };

    frame.render_widget(Paragraph::new(left), area);
    frame.render_widget(Paragraph::new(right), area);
}

fn draw_logs_screen(
    frame: &mut Frame,
    state: &WatchState,
    area: Rect,
    theme: &Theme,
    spinner: &str,
    scroll: usize,
) {
    let [header, _, body, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Min(5),
        Constraint::Length(1),
    ])
    .areas(area);

    draw_header(frame, state, header, theme, spinner);

    let title = if state.is_experience() {
        "Logs & Details"
    } else {
        "Run Logs & Details"
    };
    let block = Block::bordered()
        .border_type(BorderType::Plain)
        .border_style(theme.border())
        .title_top(panel_title(title, theme));
    let inner = block.inner(body);
    frame.render_widget(block, body);

    let lines = build_logs_lines(state, inner.width.saturating_sub(2) as usize, theme);
    let visible = inner.height as usize;
    let max_scroll = lines.len().saturating_sub(visible);
    let clamped = scroll.min(max_scroll);
    let end = (clamped + visible).min(lines.len());
    if inner.height > 0 {
        frame.render_widget(Paragraph::new(lines[clamped..end].to_vec()), inner);
    }

    let left = Line::from(vec![
        Span::styled("↑/↓", theme.bold()),
        Span::styled(" scroll  ", theme.dim()),
        Span::styled("l / Esc", theme.bold()),
        Span::styled(" dashboard  ", theme.dim()),
        Span::styled("?", theme.bold()),
        Span::styled(" help", theme.dim()),
    ]);
    let right = Line::styled(
        format!("{}-{}/{}", clamped + 1, end.max(1), lines.len().max(1)),
        theme.dim(),
    )
    .right_aligned();
    frame.render_widget(Paragraph::new(left), footer);
    frame.render_widget(Paragraph::new(right), footer);
}

fn build_logs_lines(state: &WatchState, room: usize, theme: &Theme) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let room = room.max(16);

    if let Some(exp) = &state.experience {
        if let Some(summary) = exp
            .get("summary")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            lines.push(section_heading("Summary", theme));
            for part in wrap_text(summary, room) {
                lines.push(Line::from(vec![
                    Span::raw("   "),
                    Span::styled(part, theme.ink()),
                ]));
            }
            lines.push(Line::raw(""));
        }
        if let Some(headline) = exp
            .pointer("/improvement/headline")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            lines.push(section_heading("Improvement", theme));
            for part in wrap_text(headline, room) {
                lines.push(Line::from(vec![
                    Span::raw("   "),
                    Span::styled(part, theme.green()),
                ]));
            }
            lines.push(Line::raw(""));
        }
    }

    let questions = clarifying_questions(state);
    if !questions.is_empty() {
        lines.push(section_heading("Needs your input", theme));
        for (i, q) in questions.iter().enumerate() {
            for part in wrap_text(&format!("{}. {q}", i + 1), room) {
                lines.push(Line::from(vec![
                    Span::raw("   "),
                    Span::styled(part, theme.amber()),
                ]));
            }
        }
        lines.push(Line::raw(""));
    }

    if let Some(training) = &state.training {
        if !training.learned.is_empty() {
            lines.push(section_heading("Learned", theme));
            for item in &training.learned {
                for part in wrap_text(&format!("• {item}"), room) {
                    lines.push(Line::from(vec![
                        Span::raw("   "),
                        Span::styled(part, theme.ink()),
                    ]));
                }
            }
            lines.push(Line::raw(""));
        }
        if !training.checkpoints.is_empty() {
            lines.push(section_heading("Saved versions", theme));
            for c in &training.checkpoints {
                let name = c
                    .name
                    .clone()
                    .or_else(|| c.round.map(|r| format!("round-{r}")))
                    .or_else(|| c.step.map(|s| format!("step-{s}")))
                    .unwrap_or_else(|| "-".into());
                let score = c.score.map(fmt_score).unwrap_or_else(|| "-".into());
                let diff = c
                    .difference
                    .map(|d| format!(" ({} vs current)", fmt_signed(d)))
                    .unwrap_or_default();
                let mut spans = vec![
                    Span::raw("   "),
                    Span::styled(format!("{name:<12}"), theme.faint()),
                    Span::styled(score, if c.best { theme.bold() } else { theme.ink() }),
                    Span::styled(diff, if c.best { theme.green() } else { theme.faint() }),
                ];
                if c.best {
                    spans.push(Span::styled(" ● best", theme.green()));
                }
                lines.push(Line::from(spans));
            }
            lines.push(Line::raw(""));
        }
        if !training.events.is_empty() {
            lines.push(section_heading("Events", theme));
            for (ts, msg) in collect_event_lines(state) {
                lines.push(Line::from(vec![
                    Span::raw("   "),
                    Span::styled(ts, theme.dim()),
                    Span::raw("  "),
                    Span::styled(msg, theme.ink()),
                ]));
            }
            lines.push(Line::raw(""));
        }
    }

    let journal = build_journal_lines(state, theme);
    if !journal.is_empty() {
        lines.push(section_heading("Update journal", theme));
        for line in journal {
            lines.push(line);
        }
        lines.push(Line::raw(""));
    }

    if lines.is_empty() {
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled("No logs or details yet.", theme.dim()),
        ]));
    }
    lines
}

fn section_heading(title: &str, theme: &Theme) -> Line<'static> {
    Line::from(vec![
        Span::raw(" "),
        Span::styled(title.to_string(), theme.bold()),
    ])
}

fn draw_help_overlay(frame: &mut Frame, state: &WatchState, area: Rect, theme: &Theme) {
    let w = 54u16.min(area.width.saturating_sub(4));
    let h = 13u16.min(area.height.saturating_sub(2));
    let rect = Rect {
        x: area.x + (area.width.saturating_sub(w)) / 2,
        y: area.y + (area.height.saturating_sub(h)) / 2,
        width: w,
        height: h,
    };
    frame.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Plain)
        .border_style(theme.accent())
        .title_top(theme.eyebrow("Watch Shortcuts", true));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let stop_desc = if state.is_experience() {
        "Pause the active experience (confirms first)"
    } else {
        "Cancel the active run (confirms first)"
    };
    let rows = [
        ("q / Esc", "Detach (continues running on server)"),
        ("c / p", stop_desc),
        ("l", "Toggle Logs, Events, Learned & Journal"),
        ("↑ / ↓", "Scroll inside Logs & Details"),
        ("?", "Toggle this help card"),
        ("Ctrl+C", "Detach cleanly"),
        ("Ctrl+Q", "Quit Spine"),
    ];
    let mut lines = vec![Line::raw("")];
    for (k, desc) in rows {
        lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(format!("{k:<10}"), theme.bold()),
            Span::styled(desc, theme.faint()),
        ]));
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled("  Press ? or Esc to close", theme.dim()));
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

// ---------------------------------------------------------------------------
// Helpers: timing, events, number formatting
// ---------------------------------------------------------------------------

fn stage_style(stage: &str, theme: &Theme) -> Style {
    match stage {
        "ready" => theme.green(),
        "needs_input" => theme.amber(),
        "error" => theme.red(),
        "paused" | "archived" => theme.faint(),
        _ => theme.accent(),
    }
}

fn compute_elapsed_seconds(state: &WatchState) -> f64 {
    let done = state.is_finished();
    if let Some(wall) = state.training.as_ref().and_then(|t| t.elapsed_seconds) {
        if done || state.ended {
            return wall;
        }
        return wall + state.last_poll_at.elapsed().as_secs_f64();
    }
    let source = state.experience.as_ref().or(state.run.as_ref());
    if let Some(obj) = source {
        let start = obj
            .get("started_at")
            .and_then(Value::as_str)
            .or_else(|| obj.get("created_at").and_then(Value::as_str))
            .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok());
        if done {
            let end = obj
                .get("finished_at")
                .and_then(Value::as_str)
                .or_else(|| obj.get("updated_at").and_then(Value::as_str))
                .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok());
            if let (Some(s), Some(e)) = (start, end) {
                if e >= s {
                    return (e - s).as_seconds_f64();
                }
            }
        }
        if let Some(s) = start {
            let now = OffsetDateTime::now_utc();
            if now >= s {
                let diff = (now - s).as_seconds_f64();
                if diff < 30.0 * 86_400.0 {
                    return diff;
                }
            }
        }
    }
    state.opened_at.elapsed().as_secs_f64()
}

fn collect_event_lines(state: &WatchState) -> Vec<(String, String)> {
    if let Some(training) = &state.training {
        if !training.events.is_empty() {
            return training
                .events
                .iter()
                .map(|ev| {
                    let ts = if let Some(el) = ev.elapsed_seconds {
                        fmt_mm_ss(el)
                    } else if let Some(at) = ev
                        .at
                        .as_deref()
                        .and_then(|t| OffsetDateTime::parse(t, &Rfc3339).ok())
                    {
                        let u = at.to_offset(UtcOffset::UTC);
                        format!("{:02}:{:02}", u.hour(), u.minute())
                    } else {
                        "--:--".to_string()
                    };
                    (ts, ev.message.clone())
                })
                .collect();
        }
    }
    if let Some(exp) = &state.experience {
        if let Some(activity) = exp.get("recent_activity").and_then(Value::as_array) {
            return activity
                .iter()
                .filter_map(|item| {
                    let text = item.get("text")?.as_str()?;
                    let at = item.get("at").and_then(Value::as_str).unwrap_or("");
                    let ts = OffsetDateTime::parse(at, &Rfc3339)
                        .ok()
                        .map(|d| {
                            let u = d.to_offset(UtcOffset::UTC);
                            format!("{:02}:{:02}", u.hour(), u.minute())
                        })
                        .unwrap_or_else(|| "--:--".to_string());
                    Some((ts, text.to_string()))
                })
                .collect();
        }
    }
    Vec::new()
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

fn fmt_utc_header(raw: &str) -> String {
    match OffsetDateTime::parse(raw, &Rfc3339) {
        Ok(at) => {
            let u = at.to_offset(UtcOffset::UTC);
            format!(
                "{:04}-{:02}-{:02} {:02}:{:02} UTC",
                u.year(),
                u8::from(u.month()),
                u.day(),
                u.hour(),
                u.minute()
            )
        }
        Err(_) => raw.to_string(),
    }
}

pub fn fmt_duration_compact(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let secs = total % 60;
    if hours > 0 {
        format!("{hours}h {minutes:02}m")
    } else if minutes > 0 {
        format!("{minutes}m {secs:02}s")
    } else {
        format!("{secs}s")
    }
}

fn fmt_mm_ss(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    let minutes = total / 60;
    let secs = total % 60;
    format!("{minutes:02}:{secs:02}")
}

pub fn fmt_score(val: f64) -> String {
    let abs = val.abs();
    if abs >= 1000.0 {
        format!("{val:.0}")
    } else if abs >= 10.0 {
        format!("{val:.1}")
    } else {
        fmt_trim(val, 4)
    }
}

pub fn fmt_signed(val: f64) -> String {
    if val > 0.0 {
        format!("+{}", fmt_score(val))
    } else {
        fmt_score(val)
    }
}

fn fmt_axis(val: f64) -> String {
    let abs = val.abs();
    if abs >= 10_000.0 {
        format!("{:.1}k", val / 1000.0)
    } else if abs >= 100.0 {
        format!("{val:.0}")
    } else if abs >= 10.0 {
        format!("{val:.1}")
    } else {
        fmt_trim(val, 3)
    }
}

pub fn fmt_rate(val: f64) -> String {
    if val >= 1000.0 {
        format!("{:.1}k", val / 1000.0)
    } else if val >= 10.0 {
        format!("{val:.0}")
    } else {
        fmt_trim(val, 1)
    }
}

pub fn fmt_compact_count(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

fn fmt_trim(val: f64, decimals: usize) -> String {
    let raw = format!("{val:.decimals$}");
    let trimmed = raw.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-" {
        "0".to_string()
    } else {
        trimmed.to_string()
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

fn wrap_text(text: &str, room: usize) -> Vec<String> {
    let room = room.max(8);
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut used = 0;
    let mut space: Option<(usize, usize)> = None;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > room && !line.is_empty() {
            if let Some((byte, _)) = space.filter(|(_, sw)| *sw * 2 >= room) {
                let tail = line[byte + 1..].to_string();
                line.truncate(byte);
                lines.push(line);
                used = width(&tail);
                line = tail;
            } else {
                lines.push(std::mem::take(&mut line));
                used = 0;
            }
            space = None;
            if c == ' ' {
                continue;
            }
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

    fn sample_training_experience() -> Value {
        json!({
            "experience_id": "exp-lean",
            "project_slug": "formal-math",
            "name": "Lean4 Proof Search",
            "stage": "training",
            "progress_percent": 56,
            "summary": "Training in progress.",
            "started_at": "2026-12-18T11:00:00Z",
            "budget": {"used_gpu_hours": 1.08, "cap_gpu_hours": 4.0, "cap_reached": false},
            "training": {
                "round": 4,
                "total_rounds": 8,
                "step": 36,
                "total_steps": 64,
                "elapsed_seconds": 220.0,
                "eta_seconds": 168.0,
                "gpu_hours_used": 1.08,
                "cpu_hours_used": 0.0,
                "actors": 64,
                "rollouts": 12480,
                "simulations": 54000,
                "episodes_per_sec": 252.0,
                "best": {"round": 4, "step": 36, "score": -844.0, "difference": 68.0},
                "points": [
                    {"step": 1, "round": 1, "elapsed_seconds": 6.0, "policy_score": -942.0, "selection_score": -955.0, "baseline_score": -912.0, "difference": -30.0, "episodes_per_sec": 248.0},
                    {"step": 16, "round": 2, "elapsed_seconds": 96.0, "policy_score": -887.7, "selection_score": -900.0, "baseline_score": -912.0, "difference": 24.3, "episodes_per_sec": 250.0},
                    {"step": 36, "round": 4, "elapsed_seconds": 220.0, "policy_score": -844.0, "selection_score": -856.0, "baseline_score": -912.0, "difference": 68.0, "episodes_per_sec": 252.0}
                ],
                "checkpoints": [
                    {"name": "round-002", "round": 2, "step": 16, "score": -887.7, "difference": 24.3, "best": false},
                    {"name": "round-004", "round": 4, "step": 36, "score": -844.0, "difference": 68.0, "best": true}
                ],
                "events": [
                    {"at": "2026-12-18T11:00:52Z", "elapsed_seconds": 52.0, "kind": "eval", "message": "Eval round 1: -916.5 (-4.5 vs base) - best"}
                ],
                "learned": [
                    "Decomposing multi-step algebraic goals into intermediate lemmas improved proof closure rate."
                ]
            }
        })
    }

    #[test]
    fn renders_rich_braille_training_dashboard_and_learned_panel() {
        let mut state = WatchState::new(1, "exp-lean".into(), false);
        state.update_experience(sample_training_experience(), None);

        let frame = render(&state, 120, 30);
        for want in [
            "Lean4 Proof Search",
            "formal-math",
            "2026-12-18 11:00 UTC",
            "round 4/8",
            "PLAN",
            "BUILD",
            "VERIFY",
            "TRAIN",
            "SERVE",
            "ABOVE CURRENT",
            "BEST SCORE",
            "CURRENT",
            "36 / 64",
            "Streams 64",
            "Trials 12.5k",
            "Decisions 54.0k",
            "252 trials/s",
            "ETA 2m 48s",
            "LEARNING CURVE",
            "policy -844.0",
            "best -844.0 (+68.0 vs current) @ 36",
            "CURRENT -912.0",
            "◆",
            "SAVED VERSIONS",
            "EVENTS",
            "00:52",
            "LEARNED",
            "Decomposing multi-step algebraic goals",
            "q detach",
            "c cancel",
            "l logs",
            "? help",
            "▪ live",
        ] {
            assert!(frame.contains(want), "missing {want:?}:\n{frame}");
        }
        assert!(
            !frame.contains("GPU-h") && !frame.contains("CPU-h"),
            "GPU-h/CPU-h should not appear in TUI watch:\n{frame}"
        );
        assert!(
            !frame.to_lowercase().contains("superhuman"),
            "superhuman label should not appear in TUI watch:\n{frame}"
        );
        assert!(
            frame
                .chars()
                .any(|c| ('\u{2800}'..='\u{28ff}').contains(&c) && c != '⠋'),
            "expected Braille chart characters:\n{frame}"
        );
    }

    #[test]
    fn superhuman_curve_shows_peak_live_marker_latency_and_fits_80x24() {
        let mut state = WatchState::new(1, "exp-lean4".into(), false);
        state.update_experience(
            json!({
                "experience_id": "exp-lean4",
                "project_slug": "formal-math",
                "name": "Lean 4 Multi-Step Proof Planner",
                "stage": "training",
                "progress_percent": 75,
                "summary": "Training in progress.",
                "serving": {"live": true, "status": "live", "latency_ms": 0.14},
                "training": {
                    "round": 9,
                    "total_rounds": 12,
                    "step": 72,
                    "total_steps": 96,
                    "episodes": 165888,
                    "beats_baseline": true,
                    "elapsed_seconds": 374.0,
                    "eta_seconds": 124.0,
                    "episodes_per_sec": 408.0,
                    "best": {"round": 7, "step": 56, "score": 4.25, "difference": 2.41},
                    "points": [
                        {"step": 8, "round": 1, "policy_score": 1.12, "selection_score": 0.96, "baseline_score": 1.84, "difference": -0.72, "episodes_per_sec": 340.0},
                        {"step": 24, "round": 3, "policy_score": 1.88, "selection_score": 1.72, "baseline_score": 1.84, "difference": 0.04, "episodes_per_sec": 366.0},
                        {"step": 56, "round": 7, "policy_score": 4.25, "selection_score": 4.08, "baseline_score": 1.84, "difference": 2.41, "episodes_per_sec": 398.0},
                        {"step": 72, "round": 9, "policy_score": 3.92, "selection_score": 3.74, "baseline_score": 1.84, "difference": 2.08, "episodes_per_sec": 408.0}
                    ]
                }
            }),
            None,
        );

        let wide = render(&state, 120, 32);
        for want in [
            "ABOVE CURRENT",
            "VS CURRENT",
            "SERVING LATENCY",
            "0.14 ms",
            "+2.41 vs current",
            "CURRENT 1.84",
            "◆",
            "◉",
            "165.9k eps",
        ] {
            assert!(wide.contains(want), "missing {want:?} in wide:\n{wide}");
        }
        assert!(
            !wide.to_lowercase().contains("superhuman"),
            "superhuman label should not appear in wide watch:\n{wide}"
        );

        // Verify compact 80x24 renders cleanly without panic or overflow.
        let compact = render(&state, 80, 24);
        assert!(compact.contains("LEARNING CURVE"), "{compact}");
        assert!(compact.contains("+2.41 vs current"), "{compact}");
        assert!(compact.contains("0.14 ms"), "{compact}");
        for line in compact.lines() {
            assert!(
                UnicodeWidthStr::width(line) <= 80,
                "overflow at 80 cols ({}): {line:?}",
                UnicodeWidthStr::width(line)
            );
        }
    }

    #[test]
    fn logs_help_and_pause_confirmation_work() {
        let mut state = WatchState::new(1, "exp-lean".into(), false);
        state.update_experience(sample_training_experience(), None);

        assert_eq!(
            state.handle_key(press(KeyCode::Char('?'))),
            WatchAction::None
        );
        assert_eq!(state.panel, WatchPanelMode::Help);
        let help = render(&state, 100, 28);
        assert!(help.contains("WATCH SHORTCUTS"), "{help}");
        assert_eq!(state.handle_key(press(KeyCode::Esc)), WatchAction::None);
        assert_eq!(state.panel, WatchPanelMode::Dashboard);

        assert_eq!(
            state.handle_key(press(KeyCode::Char('l'))),
            WatchAction::None
        );
        assert_eq!(state.panel, WatchPanelMode::Logs { scroll: 0 });
        let logs = render(&state, 100, 28);
        assert!(logs.contains("LOGS & DETAILS"), "{logs}");
        assert!(logs.contains("Decomposing multi-step"), "{logs}");
        assert_eq!(state.handle_key(press(KeyCode::Down)), WatchAction::None);
        assert_eq!(state.panel, WatchPanelMode::Logs { scroll: 1 });
        assert_eq!(state.handle_key(press(KeyCode::Esc)), WatchAction::None);

        assert_eq!(
            state.handle_key(press(KeyCode::Char('c'))),
            WatchAction::None
        );
        assert_eq!(state.cancel, CancelPrompt::Confirming);
        let confirm = render(&state, 100, 28);
        assert!(confirm.contains("Pause exp-lean?"), "{confirm}");
        assert_eq!(
            state.handle_key(press(KeyCode::Char('n'))),
            WatchAction::None
        );
        assert_eq!(state.cancel, CancelPrompt::None);

        assert_eq!(
            state.handle_key(press(KeyCode::Char('c'))),
            WatchAction::None
        );
        assert_eq!(
            state.handle_key(press(KeyCode::Char('y'))),
            WatchAction::RequestCancel
        );
        assert_eq!(state.cancel, CancelPrompt::Sending);
        assert_eq!(
            state.handle_key(press(KeyCode::Char('q'))),
            WatchAction::Detach
        );
    }

    #[test]
    fn renders_opaque_experience_needs_input_without_training() {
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
                "kind": "progress",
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
}
