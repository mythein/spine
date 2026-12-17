//! The full-screen live training watch dashboard: high-resolution 2×4 Unicode Braille
//! metric charts, dual progress bars, checkpoints and events panels, interactive cancel,
//! logs/details view and help overlay. Zero external chart crates.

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
use crate::commands::run::{finished, percent, sanitize_run, stage_label, status_label};
use crate::output::cell;

const BRAILLE_BITS: [[u8; 4]; 2] = [
    [0x01, 0x02, 0x04, 0x40], // left column (sub_x = 0): dots 1, 2, 3, 7
    [0x08, 0x10, 0x20, 0x80], // right column (sub_x = 1): dots 4, 5, 6, 8
];

const MINI_BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

const PIPELINE_STAGES: [(&str, &str); 7] = [
    ("queued", "Queued"),
    ("planning", "Planning"),
    ("building", "Building"),
    ("checking", "Validating"),
    ("training", "Training"),
    ("evaluating", "Evaluating"),
    ("packaging", "Packaging"),
];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunMetrics {
    pub iteration: Option<u64>,
    pub total_iterations: Option<u64>,
    pub round: Option<u64>,
    pub total_rounds: Option<u64>,
    pub episodes: Option<u64>,
    pub steps: Option<u64>,
    pub wall_seconds: Option<f64>,
    pub episodes_per_sec: Option<f64>,
    pub eta_seconds: Option<f64>,
    pub gpu_hours_used: Option<f64>,
    pub cpu_hours_used: Option<f64>,
    pub best: Option<BestMetric>,
    pub history: Vec<MetricPoint>,
    pub checkpoints: Vec<CheckpointRow>,
    pub events: Vec<EventRow>,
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
    pub elapsed_seconds: Option<f64>,
    pub policy_score: Option<f64>,
    pub baseline_score: Option<f64>,
    pub selection_score: Option<f64>,
    pub difference: Option<f64>,
    pub margin: Option<f64>,
    pub episodes: Option<u64>,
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
    pub at: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EventRow {
    pub at: Option<String>,
    pub elapsed_seconds: Option<f64>,
    pub kind: Option<String>,
    pub message: String,
}

impl RunMetrics {
    pub fn from_run(run: &Value) -> Option<Self> {
        let obj = run.get("metrics")?.as_object()?;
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

        let history = obj
            .get("history")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(Value::as_object)
                    .map(|row| MetricPoint {
                        step: row.get("step").and_then(Value::as_u64),
                        round: row.get("round").and_then(Value::as_u64),
                        elapsed_seconds: nonneg_f64(row.get("elapsed_seconds")),
                        policy_score: finite_f64(row.get("policy_score")),
                        baseline_score: finite_f64(row.get("baseline_score")),
                        selection_score: finite_f64(row.get("selection_score")),
                        difference: finite_f64(row.get("difference")),
                        margin: nonneg_f64(row.get("margin")),
                        episodes: row.get("episodes").and_then(Value::as_u64),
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
                        at: row.get("at").and_then(Value::as_str).map(String::from),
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
                            kind: row.get("kind").and_then(Value::as_str).map(String::from),
                            message,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        Some(Self {
            iteration: obj.get("iteration").and_then(Value::as_u64),
            total_iterations: obj.get("total_iterations").and_then(Value::as_u64),
            round: obj.get("round").and_then(Value::as_u64),
            total_rounds: obj.get("total_rounds").and_then(Value::as_u64),
            episodes: obj.get("episodes").and_then(Value::as_u64),
            steps: obj.get("steps").and_then(Value::as_u64),
            wall_seconds: nonneg_f64(obj.get("wall_seconds")),
            episodes_per_sec: nonneg_f64(obj.get("episodes_per_sec")),
            eta_seconds: nonneg_f64(obj.get("eta_seconds")),
            gpu_hours_used: nonneg_f64(obj.get("gpu_hours_used")),
            cpu_hours_used: nonneg_f64(obj.get("cpu_hours_used")),
            best,
            history,
            checkpoints,
            events,
        })
    }

    pub fn has_plottable_history(&self) -> bool {
        self.history.iter().any(|p| {
            p.policy_score.is_some() || p.selection_score.is_some() || p.baseline_score.is_some()
        })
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
    pub run_id: String,
    pub run: Option<Value>,
    pub metrics: Option<RunMetrics>,
    pub ended: bool,
    pub error: Option<String>,
    pub panel: WatchPanelMode,
    pub cancel: CancelPrompt,
    pub opened_at: Instant,
    pub last_poll_at: Instant,
    pub last_stage: Option<String>,
    pub last_stage_at: Instant,
    pub standalone: bool,
}

impl WatchState {
    pub fn new(job: u64, run_id: String, standalone: bool) -> Self {
        let now = Instant::now();
        Self {
            job,
            run_id,
            run: None,
            metrics: None,
            ended: false,
            error: None,
            panel: WatchPanelMode::Dashboard,
            cancel: CancelPrompt::None,
            opened_at: now,
            last_poll_at: now,
            last_stage: None,
            last_stage_at: now,
            standalone,
        }
    }

    pub fn update_run(&mut self, run: Value) {
        let clean = sanitize_run(&run);
        let stage = clean.get("stage").and_then(Value::as_str).map(String::from);
        if stage != self.last_stage {
            self.last_stage = stage;
            self.last_stage_at = Instant::now();
        }
        self.last_poll_at = Instant::now();
        self.metrics = RunMetrics::from_run(&clean);
        if finished(&clean) {
            self.ended = true;
            if matches!(
                self.cancel,
                CancelPrompt::Confirming | CancelPrompt::Sending
            ) {
                self.cancel = CancelPrompt::None;
            }
        }
        self.error = None;
        self.run = Some(clean);
    }

    pub fn apply_cancel_ok(&mut self, run: Value) {
        let clean = sanitize_run(&run);
        let status = clean
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.update_run(clean);
        let text = if status == "cancelled" {
            "Run cancelled.".to_string()
        } else {
            "Cancellation requested; the run stops at its next step.".to_string()
        };
        self.cancel = CancelPrompt::Notice { text, error: false };
    }

    pub fn apply_cancel_err(&mut self, error: String) {
        self.cancel = CancelPrompt::Notice {
            text: format!("Could not cancel: {error}"),
            error: true,
        };
    }

    pub fn is_finished(&self) -> bool {
        self.run.as_ref().is_some_and(finished)
    }

    fn cancel_requested(&self) -> bool {
        self.run
            .as_ref()
            .and_then(|r| r.get("cancel_requested"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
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
                KeyCode::Char('c') => {
                    if self.is_finished() {
                        // Finished runs cannot be cancelled.
                    } else if self.cancel_requested() {
                        self.cancel = CancelPrompt::Notice {
                            text: "Cancellation already requested; the run stops at its next step."
                                .to_string(),
                            error: false,
                        };
                    } else if !matches!(self.cancel, CancelPrompt::Sending) {
                        self.cancel = CancelPrompt::Confirming;
                    }
                }
                _ => {}
            },
        }
        WatchAction::None
    }
}

/// Compact one-line summary for Home transcript `Item::Follow` cards when `metrics` is present.
pub fn compact_metrics_summary(run: &Value) -> Option<String> {
    let metrics = RunMetrics::from_run(run)?;
    let mut parts = Vec::new();
    if let Some(best) = &metrics.best {
        if let Some(score) = best.score {
            let text = match best.difference {
                Some(diff) => format!("best {} ({} vs base)", fmt_score(score), fmt_signed(diff)),
                None => format!("best {}", fmt_score(score)),
            };
            parts.push(text);
        }
    } else if let Some(score) = metrics.history.iter().rev().find_map(|p| p.policy_score) {
        parts.push(format!("score {}", fmt_score(score)));
    }
    if let (Some(iter), Some(total)) = (metrics.iteration, metrics.total_iterations) {
        if total > 0 {
            parts.push(format!("iter {iter}/{total}"));
        }
    }
    if let Some(episodes) = metrics.episodes.filter(|e| *e > 0) {
        parts.push(format!("{} episodes", fmt_compact_count(episodes)));
    }
    if let Some(rate) = metrics.episodes_per_sec.filter(|r| *r > 0.0) {
        parts.push(format!("{} ep/s", fmt_rate(rate)));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

// ---------------------------------------------------------------------------
// 2x4 Unicode Braille Canvas
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Layer {
    Baseline = 0,
    Selection = 1,
    Policy = 2,
    Best = 3,
}

#[derive(Debug, Clone, Copy, Default)]
struct BrailleCell {
    /// Separate 2×4 Braille bitmasks per series layer so overlapping series inside one
    /// character cell never bleed dots into another layer's colour.
    masks: [u8; 4],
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
        let cell = &mut self.cells[cy * self.cols + cx];
        cell.masks[layer as usize] |= BRAILLE_BITS[sx][sy];
    }

    /// Highlight the best checkpoint with a crisp 2×2 Braille beacon anchored on `(px, py)`
    /// inside its own cell so it sits flush on the curve peak at subpixel accuracy.
    fn mark_best(&mut self, px: usize, py: usize) {
        if px >= self.pixel_w() || py >= self.pixel_h() {
            return;
        }
        let cx = px / 2;
        let cy = py / 4;
        let sy = py % 4;
        let sy_pair = if sy > 0 { sy - 1 } else { 1 };
        let cell = &mut self.cells[cy * self.cols + cx];
        cell.masks[Layer::Best as usize] |= BRAILLE_BITS[0][sy]
            | BRAILLE_BITS[1][sy]
            | BRAILLE_BITS[0][sy_pair]
            | BRAILLE_BITS[1][sy_pair];
    }

    fn horizontal_dotted(&mut self, py: usize, layer: Layer, stride: usize) {
        let stride = stride.max(1);
        for px in (0..self.pixel_w()).step_by(stride) {
            self.set(px, py, layer);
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
                let (ch, style) = if cell.masks[Layer::Best as usize] != 0 {
                    (
                        char::from_u32(0x2800 + u32::from(cell.masks[Layer::Best as usize]))
                            .unwrap_or(' '),
                        theme.green().add_modifier(Modifier::BOLD),
                    )
                } else if cell.masks[Layer::Policy as usize] != 0 {
                    (
                        char::from_u32(0x2800 + u32::from(cell.masks[Layer::Policy as usize]))
                            .unwrap_or(' '),
                        theme.accent(),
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
                        theme.dim(),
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

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

pub fn draw(frame: &mut Frame, state: &WatchState, theme: &Theme, spinner: &str) {
    let outer = frame.area();
    let pad_top = u16::from(outer.height >= 20);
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
                format!("Watching {}…", state.run_id),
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

    let show_bars = has_bar_two(state);
    let bars_height: u16 = if show_bars { 2 } else { 1 };
    let gap_a: u16 = u16::from(area.height >= 22);
    let gap_b: u16 = u16::from(area.height >= 36);
    let gap_c: u16 = u16::from(area.height >= 20);
    let bottom_h: u16 = if area.height >= 34 {
        7
    } else if area.height >= 24 {
        6
    } else if area.height >= 20 {
        5
    } else {
        0
    };
    let gap_d: u16 = u16::from(bottom_h > 0 && area.height >= 26);

    let [header, _, status, _, bars, _, chart, _, bottom, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(gap_a),
        Constraint::Length(1),
        Constraint::Length(gap_b),
        Constraint::Length(bars_height),
        Constraint::Length(gap_c),
        Constraint::Min(7),
        Constraint::Length(gap_d),
        Constraint::Length(bottom_h),
        Constraint::Length(1),
    ])
    .areas(area);

    draw_header(frame, state, header, theme);
    draw_status_row(frame, state, status, theme, spinner);
    draw_progress_bars(frame, state, bars, theme);
    draw_main_panel(frame, state, chart, theme, spinner);
    if bottom_h > 0 {
        draw_bottom_split(frame, state, bottom, theme);
    }
    draw_footer(frame, state, footer, theme, spinner);

    if state.panel == WatchPanelMode::Help {
        draw_help_overlay(frame, outer, theme);
    }
}

fn draw_header(frame: &mut Frame, state: &WatchState, area: Rect, theme: &Theme) {
    let [line1, line2] =
        Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(area);

    let task_name = state
        .run
        .as_ref()
        .map(|r| cell(r.get("task_name"), ""))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Training run".to_string());
    let world_id = state
        .run
        .as_ref()
        .and_then(|r| r.get("world_id"))
        .and_then(Value::as_str);

    let started = state
        .run
        .as_ref()
        .and_then(|r| {
            r.get("started_at")
                .and_then(Value::as_str)
                .or_else(|| r.get("created_at").and_then(Value::as_str))
        })
        .map(fmt_utc_header);

    let right1 = started.map(|ts| {
        Line::from(vec![
            Span::styled("started ", theme.dim()),
            Span::styled(ts, theme.ink()),
        ])
        .right_aligned()
    });
    let right1_w = right1.as_ref().map_or(0, |l| l.width() + 2);
    let left1_room = (line1.width as usize).saturating_sub(right1_w);

    let mut left1_spans = Vec::new();
    let id_w = width(&state.run_id);
    let world_w = world_id.map_or(0, |w| width("  world ") + width(w));
    let show_world = world_id.is_some() && width(&task_name) + id_w + 2 + world_w <= left1_room;
    let task_room = left1_room
        .saturating_sub(id_w + 2 + if show_world { world_w } else { 0 })
        .max(8);
    left1_spans.push(Span::styled(clip(&task_name, task_room), theme.bold()));
    left1_spans.push(Span::raw("  "));
    left1_spans.push(Span::styled(state.run_id.clone(), theme.dim()));
    if show_world {
        if let Some(world) = world_id {
            left1_spans.push(Span::styled("  world ", theme.dim()));
            left1_spans.push(Span::styled(world.to_string(), theme.faint()));
        }
    }
    frame.render_widget(Paragraph::new(Line::from(left1_spans)), line1);
    if let Some(right1) = right1 {
        frame.render_widget(Paragraph::new(right1), line1);
    }

    // Line 2: profile, budget, via, optional verdict pill | elapsed
    let elapsed_secs = compute_elapsed_seconds(state);
    let right2 = Line::from(vec![
        Span::styled("elapsed ", theme.dim()),
        Span::styled(fmt_duration_compact(elapsed_secs), theme.ink()),
    ])
    .right_aligned();
    let right2_w = right2.width() + 2;
    let left2_room = (line2.width as usize).saturating_sub(right2_w);

    let mut left2_spans: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    let push_kv =
        |spans: &mut Vec<Span<'static>>, used: &mut usize, k: &str, v: String, style: Style| {
            let gap = if spans.is_empty() { 0 } else { 3 };
            let need = gap + width(k) + 1 + width(&v);
            if *used + need > left2_room {
                return;
            }
            if gap > 0 {
                spans.push(Span::raw("   "));
            }
            spans.push(Span::styled(format!("{k} "), theme.dim()));
            spans.push(Span::styled(v, style));
            *used += need;
        };

    if let Some(run) = &state.run {
        let profile = run
            .get("profile")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty())
            .unwrap_or("balanced");
        push_kv(
            &mut left2_spans,
            &mut used,
            "profile",
            profile.to_string(),
            theme.bold(),
        );

        if let Some(hours) = finite_f64(run.get("max_gpu_hours")) {
            push_kv(
                &mut left2_spans,
                &mut used,
                "budget",
                format!("{} GPU-h", fmt_hours(hours)),
                theme.bold(),
            );
        }

        let via = match run.get("created_via").and_then(Value::as_str) {
            Some("console") => Some("Console"),
            Some("api_key") => Some("CLI"),
            _ => None,
        };
        if let Some(via) = via {
            push_kv(
                &mut left2_spans,
                &mut used,
                "via",
                via.to_string(),
                theme.bold(),
            );
        }

        if let Some(verdict) = run.pointer("/result/verdict").and_then(Value::as_str) {
            let (label, style) = match verdict {
                "better" => ("● Better", theme.green().add_modifier(Modifier::BOLD)),
                "not_better" => ("● Not better", theme.amber().add_modifier(Modifier::BOLD)),
                "inconclusive" => ("● Inconclusive", theme.faint()),
                other => (other, theme.faint()),
            };
            let gap = if left2_spans.is_empty() { 0 } else { 3 };
            if used + gap + width(label) <= left2_room {
                if gap > 0 {
                    left2_spans.push(Span::raw("   "));
                }
                left2_spans.push(Span::styled(label.to_string(), style));
            }
        }
    }

    frame.render_widget(Paragraph::new(Line::from(left2_spans)), line2);
    frame.render_widget(Paragraph::new(right2), line2);
}

fn draw_status_row(
    frame: &mut Frame,
    state: &WatchState,
    area: Rect,
    theme: &Theme,
    spinner: &str,
) {
    let status = state
        .run
        .as_ref()
        .and_then(|r| r.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let stage = state
        .run
        .as_ref()
        .and_then(|r| r.get("stage"))
        .and_then(Value::as_str)
        .unwrap_or("");

    let left = if state.run.is_none() {
        if let Some(err) = &state.error {
            Line::from(vec![
                Span::styled("✗ ", theme.red()),
                Span::styled(clip(err, area.width as usize), theme.red()),
            ])
        } else {
            Line::from(vec![
                Span::styled(format!("{spinner} "), theme.accent()),
                Span::styled("Connecting…", theme.bold()),
            ])
        }
    } else {
        match status {
            "succeeded" => {
                let mut spans = vec![
                    Span::styled("✓ ", theme.green().add_modifier(Modifier::BOLD)),
                    Span::styled("Finished", theme.bold()),
                ];
                if let Some(diff) = finite_f64(
                    state
                        .run
                        .as_ref()
                        .and_then(|r| r.pointer("/result/difference")),
                ) {
                    let margin =
                        finite_f64(state.run.as_ref().and_then(|r| r.pointer("/result/margin")));
                    let detail = match margin {
                        Some(m) => {
                            format!("  {} ± {} vs baseline", fmt_signed(diff), fmt_trim(m, 1))
                        }
                        None => format!("  {} vs baseline", fmt_signed(diff)),
                    };
                    spans.push(Span::styled(detail, theme.faint()));
                }
                Line::from(spans)
            }
            "failed" => Line::from(vec![
                Span::styled("✗ ", theme.red().add_modifier(Modifier::BOLD)),
                Span::styled("Failed", theme.bold()),
            ]),
            "cancelled" => Line::from(vec![
                Span::styled("● ", theme.amber().add_modifier(Modifier::BOLD)),
                Span::styled("Cancelled", theme.bold()),
            ]),
            _ => {
                let label = if status == "running" && !stage.is_empty() {
                    stage_label(stage)
                } else if !status.is_empty() {
                    status_label(status)
                } else {
                    "Starting"
                };
                let mut spans = vec![
                    Span::styled(format!("{spinner} "), theme.accent()),
                    Span::styled(label.to_string(), theme.bold()),
                ];
                if let Some(stage_secs) = compute_stage_elapsed_seconds(state) {
                    spans.push(Span::styled(
                        format!("  for {}", fmt_duration_compact(stage_secs)),
                        theme.faint(),
                    ));
                }
                if state.cancel_requested() {
                    spans.push(Span::styled("  · stopping…", theme.amber()));
                }
                Line::from(spans)
            }
        }
    };

    let right = if let Some((round, total)) = state
        .metrics
        .as_ref()
        .and_then(|m| m.round.zip(m.total_rounds))
        .filter(|(_, total)| *total > 0)
    {
        Some(
            Line::from(vec![
                Span::styled("round ", theme.dim()),
                Span::styled(format!("{round}/{total}"), theme.ink()),
            ])
            .right_aligned(),
        )
    } else {
        stage_index(stage, status).map(|idx| {
            Line::from(vec![
                Span::styled("stage ", theme.dim()),
                Span::styled(format!("{idx}/{}", PIPELINE_STAGES.len()), theme.ink()),
            ])
            .right_aligned()
        })
    };

    frame.render_widget(Paragraph::new(left), area);
    if let Some(right) = right {
        frame.render_widget(Paragraph::new(right), area);
    }
}

fn has_bar_two(state: &WatchState) -> bool {
    let max_gpu = state
        .run
        .as_ref()
        .and_then(|r| finite_f64(r.get("max_gpu_hours")));
    let m = state.metrics.as_ref();
    max_gpu.is_some()
        || m.and_then(|m| m.gpu_hours_used).is_some()
        || m.and_then(|m| m.cpu_hours_used).is_some()
        || m.and_then(|m| m.episodes).is_some()
}

fn draw_progress_bars(frame: &mut Frame, state: &WatchState, area: Rect, theme: &Theme) {
    let total_w = area.width as usize;
    let status = state
        .run
        .as_ref()
        .and_then(|r| r.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let metrics = state.metrics.as_ref();

    // Bar 1 values
    let (left1_label, left1_val, frac1, pct1) = match metrics
        .and_then(|m| m.iteration.zip(m.total_iterations))
        .filter(|(_, total)| *total > 0)
    {
        Some((iter, total)) => {
            let f = (iter as f64 / total as f64).clamp(0.0, 1.0);
            let p = (f * 100.0).round() as u64;
            ("iter  ", format!("{iter} / {total}"), f, p.min(100))
        }
        None => {
            let p = state.run.as_ref().map_or(0, percent);
            (
                "stage ",
                format!("{p}%"),
                (p as f64 / 100.0).clamp(0.0, 1.0),
                p,
            )
        }
    };

    let mut right1_spans: Vec<Span<'static>> =
        vec![Span::styled(format!("{pct1:>3}%"), theme.faint())];
    if let Some(rate) = metrics
        .and_then(|m| m.episodes_per_sec)
        .filter(|r| *r > 0.0)
    {
        right1_spans.push(Span::raw("   "));
        right1_spans.push(Span::styled(fmt_rate(rate), theme.ink()));
        right1_spans.push(Span::styled(" ep/s", theme.faint()));
    }
    if !state.is_finished() {
        if let Some(eta) = metrics.and_then(|m| m.eta_seconds).filter(|e| *e > 0.0) {
            right1_spans.push(Span::styled("  ·  ETA ", theme.dim()));
            right1_spans.push(Span::styled(fmt_duration_compact(eta), theme.ink()));
        }
    }

    // Bar 2 values
    let max_gpu = state
        .run
        .as_ref()
        .and_then(|r| finite_f64(r.get("max_gpu_hours")))
        .filter(|h| *h > 0.0);
    let gpu_used = metrics.and_then(|m| m.gpu_hours_used).or_else(|| {
        finite_f64(
            state
                .run
                .as_ref()
                .and_then(|r| r.pointer("/result/gpu_hours")),
        )
    });
    let cpu_used = metrics.and_then(|m| m.cpu_hours_used).or_else(|| {
        finite_f64(
            state
                .run
                .as_ref()
                .and_then(|r| r.pointer("/result/cpu_hours")),
        )
    });
    let episodes = metrics.and_then(|m| m.episodes);

    enum Row2Kind {
        GpuBar { val: String, frac: f64, pct: u64 },
        Info { label: &'static str, val: String },
        None,
    }

    let row2 = match (max_gpu, gpu_used, cpu_used) {
        (Some(cap), Some(used), cpu) if used > 0.0 || cpu.unwrap_or(0.0) == 0.0 => {
            let frac = (used / cap).clamp(0.0, 1.0);
            let pct = (frac * 100.0).round() as u64;
            Row2Kind::GpuBar {
                val: format!("{} / {} GPU-h", fmt_hours(used), fmt_hours(cap)),
                frac,
                pct: pct.min(100),
            }
        }
        (_, _, Some(cpu)) if cpu > 0.0 => Row2Kind::Info {
            label: "budget",
            val: format!("{} CPU-h", fmt_hours(cpu)),
        },
        (Some(cap), None, _) => Row2Kind::Info {
            label: "budget",
            val: format!("{} GPU-h cap", fmt_hours(cap)),
        },
        _ if episodes.is_some() => Row2Kind::Info {
            label: "work  ",
            val: format!("{} episodes", fmt_compact_count(episodes.unwrap_or(0))),
        },
        _ => Row2Kind::None,
    };

    let left1_w = width(left1_label) + 1 + width(&left1_val);
    let left2_w = match &row2 {
        Row2Kind::GpuBar { val, .. } => width("budget") + 1 + width(val),
        Row2Kind::Info { label, val } => width(label) + 1 + width(val),
        Row2Kind::None => 0,
    };
    let left_col = left1_w.max(left2_w).min(total_w / 2);

    let right1_w: usize = right1_spans.iter().map(|s| width(&s.content)).sum();
    let right2_spans: Vec<Span<'static>> = match &row2 {
        Row2Kind::GpuBar { pct, .. } => {
            let mut spans = vec![Span::styled(format!("{pct:>3}%"), theme.faint())];
            if let Some(ep) = episodes {
                spans.push(Span::raw("   "));
                spans.push(Span::styled(fmt_compact_count(ep), theme.ink()));
                spans.push(Span::styled(" episodes", theme.faint()));
            }
            spans
        }
        Row2Kind::Info { .. } => {
            if let Some(ep) = episodes.filter(|_| max_gpu.is_some() || cpu_used.is_some()) {
                vec![
                    Span::styled(fmt_compact_count(ep), theme.ink()),
                    Span::styled(" episodes", theme.faint()),
                ]
            } else {
                Vec::new()
            }
        }
        Row2Kind::None => Vec::new(),
    };
    let right2_w: usize = right2_spans.iter().map(|s| width(&s.content)).sum();
    let right_col = right1_w.max(right2_w);

    let bar_w = total_w.saturating_sub(left_col + right_col + 6);
    let bar1_color = match status {
        "succeeded" => theme.green(),
        "failed" => theme.red(),
        "cancelled" => theme.amber(),
        _ => theme.accent(),
    };

    let row1_rect = Rect { height: 1, ..area };
    let mut r1 = vec![
        Span::styled(left1_label, theme.dim()),
        Span::raw(" "),
        Span::styled(left1_val.clone(), theme.ink()),
        Span::raw(" ".repeat(left_col.saturating_sub(left1_w) + 3)),
    ];
    if bar_w >= 6 {
        r1.extend(thin_bar(frac1, bar_w, bar1_color, theme.track()));
        r1.push(Span::raw("   "));
    }
    r1.extend(right1_spans);
    frame.render_widget(Paragraph::new(Line::from(r1)), row1_rect);

    if area.height >= 2 {
        let row2_rect = Rect {
            y: area.y + 1,
            height: 1,
            ..area
        };
        match row2 {
            Row2Kind::GpuBar { val, frac, .. } => {
                let mut r2 = vec![
                    Span::styled("budget", theme.dim()),
                    Span::raw(" "),
                    Span::styled(val.clone(), theme.ink()),
                    Span::raw(" ".repeat(left_col.saturating_sub(left2_w) + 3)),
                ];
                if bar_w >= 6 {
                    r2.extend(thin_bar(frac, bar_w, theme.ink(), theme.track()));
                    r2.push(Span::raw("   "));
                }
                r2.extend(right2_spans);
                frame.render_widget(Paragraph::new(Line::from(r2)), row2_rect);
            }
            Row2Kind::Info { label, val } => {
                let left_line = Line::from(vec![
                    Span::styled(label, theme.dim()),
                    Span::raw(" "),
                    Span::styled(val, theme.faint()),
                ]);
                frame.render_widget(Paragraph::new(left_line), row2_rect);
                if !right2_spans.is_empty() {
                    frame.render_widget(
                        Paragraph::new(Line::from(right2_spans).right_aligned()),
                        row2_rect,
                    );
                }
            }
            Row2Kind::None => {}
        }
    }
}

fn thin_bar(frac: f64, width: usize, fill_style: Style, track_style: Style) -> [Span<'static>; 2] {
    let filled = ((frac.clamp(0.0, 1.0)) * width as f64).round() as usize;
    let filled = filled.min(width);
    [
        Span::styled("━".repeat(filled), fill_style),
        Span::styled("─".repeat(width.saturating_sub(filled)), track_style),
    ]
}

fn draw_main_panel(
    frame: &mut Frame,
    state: &WatchState,
    area: Rect,
    theme: &Theme,
    spinner: &str,
) {
    if let Some(metrics) = state.metrics.as_ref().filter(|m| m.has_plottable_history()) {
        draw_score_chart(frame, metrics, area, theme);
    } else {
        draw_pipeline_panel(frame, state, area, theme, spinner);
    }
}

fn panel_title(name: &str, theme: &Theme) -> Line<'static> {
    Line::from(vec![
        Span::styled("─ ", theme.border()),
        Span::styled(format!("{name} "), theme.ink()),
    ])
}

fn draw_score_chart(frame: &mut Frame, metrics: &RunMetrics, area: Rect, theme: &Theme) {
    let title_left = panel_title("Score", theme);
    let legend = build_legend(metrics, area.width.saturating_sub(18) as usize, theme);

    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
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

    // Collect Y range from real series only.
    let mut y_vals: Vec<f64> = Vec::new();
    for pt in &metrics.history {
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
    if let Some(best) = metrics.best.as_ref().and_then(|b| b.score) {
        y_vals.push(best);
    }
    if y_vals.is_empty() {
        return;
    }
    let raw_min = y_vals.iter().copied().fold(f64::INFINITY, f64::min);
    let raw_max = y_vals.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let (y_min, y_max) = nice_y_bounds(raw_min, raw_max);

    // Determine X domain and axis label.
    let uses_step =
        metrics.history.iter().any(|p| p.step.is_some()) || metrics.total_iterations.is_some();
    let x_of = |idx: usize, pt: &MetricPoint| -> f64 {
        if uses_step {
            pt.step.or(pt.round).unwrap_or(idx as u64) as f64
        } else {
            pt.round.unwrap_or(idx as u64) as f64
        }
    };
    let max_pt_x = metrics
        .history
        .iter()
        .enumerate()
        .map(|(i, p)| x_of(i, p))
        .fold(0.0_f64, f64::max);
    let x_min = 0.0_f64;
    let x_max = if uses_step {
        metrics
            .total_iterations
            .map_or(max_pt_x, |t| (t as f64).max(max_pt_x))
    } else {
        metrics
            .total_rounds
            .map_or(max_pt_x, |t| (t as f64).max(max_pt_x))
    }
    .max(1.0);
    let x_axis_name = if uses_step { "iteration" } else { "round" };

    // Decide whether to render bottom mini bar-chart strip.
    let strip = detect_mini_strip(metrics, x_of);
    let strip_h = u16::from(strip.is_some() && inner.height >= 5);
    let [plot_area, x_axis_area, strip_area] = Layout::vertical([
        Constraint::Min(2),
        Constraint::Length(1),
        Constraint::Length(strip_h),
    ])
    .areas(inner);

    // Format Y ticks.
    let top_tick = fmt_axis(y_max);
    let mid_tick = fmt_axis((y_min + y_max) / 2.0);
    let bot_tick = fmt_axis(y_min);
    let label_w = [top_tick.len(), mid_tick.len(), bot_tick.len(), 4]
        .into_iter()
        .max()
        .unwrap_or(4)
        .min(8);
    let gutter = label_w + 2; // 1 leading space + label + 1 gap
    let plot_cols = (plot_area.width as usize).saturating_sub(gutter + 1);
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

    // 1. Baseline horizontal dotted reference line (1 dot per cell column).
    if let Some(base) = metrics.history.iter().rev().find_map(|p| p.baseline_score) {
        canvas.horizontal_dotted(map_y(base), Layer::Baseline, 2);
    }

    // 2. Selection score series (warm orange, continuous smooth curve).
    let selection_pts: Vec<(f64, f64)> = metrics
        .history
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
        Layer::Selection,
    );

    // 3. Policy score series (accent cyan/blue, continuous smooth curve).
    let policy_pts: Vec<(f64, f64)> = metrics
        .history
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
        Layer::Policy,
    );

    // 4. Best score green marker dot.
    if let Some(best) = &metrics.best {
        if let Some(score) = best.score {
            let best_x = if uses_step {
                best.step.or(best.round)
            } else {
                best.round.or(best.step)
            }
            .map(|v| v as f64)
            .or_else(|| {
                metrics
                    .history
                    .iter()
                    .enumerate()
                    .filter_map(|(i, p)| p.policy_score.map(|s| (x_of(i, p), s)))
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(x, _)| x)
            });
            if let Some(bx) = best_x {
                canvas.mark_best(map_x(bx), map_y(score));
            }
        }
    }

    // Render Y labels + Braille plot rows.
    let braille_lines = canvas.into_lines(theme);
    let mid_row = plot_rows / 2;
    let bot_row = plot_rows - 1;
    let mut combined: Vec<Line<'static>> = Vec::with_capacity(plot_rows);
    for (row_idx, braille_line) in braille_lines.into_iter().enumerate() {
        let tick = if row_idx == 0 {
            top_tick.as_str()
        } else if row_idx == bot_row {
            bot_tick.as_str()
        } else if plot_rows >= 5 && row_idx == mid_row {
            mid_tick.as_str()
        } else {
            ""
        };
        let mut spans = Vec::with_capacity(braille_line.spans.len() + 2);
        spans.push(Span::styled(format!(" {:>label_w$} ", tick), theme.dim()));
        spans.extend(braille_line.spans);
        combined.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(combined), plot_area);

    // Render X-axis row: 0 ... quarter ticks ... iteration ... total
    let x_row = build_axis_row(gutter, plot_cols, x_min, x_max, x_axis_name, theme);
    frame.render_widget(Paragraph::new(x_row), x_axis_area);

    // Render optional bottom mini bar strip (ep/s or gain).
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
    // Keep an even number of intervals so the midpoint tick is also a clean round value.
    let steps = ((hi - lo) / step).round() as i64;
    if steps % 2 != 0 {
        hi += step;
    }
    (lo, hi)
}

/// Column-continuous floating-point curve sampling: evaluates exact linear interpolation at
/// every horizontal Braille subpixel so lines are crisp, 1-dot wide, and never break into
/// disconnected scatter dots on dense histories.
#[allow(clippy::too_many_arguments)]
fn draw_series_smooth(
    canvas: &mut BrailleCanvas,
    pts: &[(f64, f64)],
    x_min: f64,
    x_max: f64,
    y_min: f64,
    y_max: f64,
    layer: Layer,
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

    if pts.len() == 1 {
        canvas.set(map_x(pts[0].0), map_y(pts[0].1), layer);
        return;
    }

    let mut sorted: Vec<(f64, f64)> = pts.to_vec();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));

    let px_start = map_x(sorted[0].0);
    let px_end = map_x(sorted[sorted.len() - 1].0);
    if px_start == px_end {
        for &(_, y) in &sorted {
            canvas.set(px_start, map_y(y), layer);
        }
        return;
    }

    let denom = pw.saturating_sub(1).max(1) as f64;
    let mut seg = 0usize;
    let mut prev_py: Option<usize> = None;

    for px in px_start..=px_end {
        let x = if px == px_start {
            sorted[0].0
        } else if px == px_end {
            sorted[sorted.len() - 1].0
        } else {
            x_min + (px as f64 / denom) * x_span
        };
        while seg + 1 < sorted.len() - 1 && sorted[seg + 1].0 < x {
            seg += 1;
        }
        let (x0, y0) = sorted[seg];
        let (x1, y1) = sorted[seg + 1];
        let y = if (x1 - x0).abs() < 1e-12 {
            y1
        } else {
            let alpha = ((x - x0) / (x1 - x0)).clamp(0.0, 1.0);
            y0 + alpha * (y1 - y0)
        };
        let py = map_y(y);

        if let Some(p0) = prev_py {
            if p0.abs_diff(py) > 1 {
                let mid = (p0 + py) / 2;
                let (lo1, hi1) = if p0 < mid { (p0, mid) } else { (mid, p0) };
                for yy in lo1..=hi1 {
                    canvas.set(px.saturating_sub(1), yy, layer);
                }
                let (lo2, hi2) = if mid < py { (mid, py) } else { (py, mid) };
                for yy in lo2..=hi2 {
                    canvas.set(px, yy, layer);
                }
            }
        }
        canvas.set(px, py, layer);
        prev_py = Some(py);
    }
}

fn build_legend(metrics: &RunMetrics, max_width: usize, theme: &Theme) -> Line<'static> {
    let policy = metrics.history.iter().rev().find_map(|p| p.policy_score);
    let selection = metrics.history.iter().rev().find_map(|p| p.selection_score);
    let base = metrics.history.iter().rev().find_map(|p| p.baseline_score);
    let best = metrics.best.as_ref().and_then(|b| {
        b.score.map(|score| {
            let at = b.step.or(b.round);
            (score, at)
        })
    });

    // Priority order for dropping on narrow screens: drop base first, then selection, then best.
    struct Item {
        priority: u8,
        spans: Vec<Span<'static>>,
        w: usize,
    }
    let mut items = Vec::new();
    if let Some(val) = policy {
        let text = fmt_score(val);
        let spans = vec![
            Span::styled("─ ", theme.accent()),
            Span::styled("policy ", theme.faint()),
            Span::styled(text, theme.ink()),
        ];
        let w = spans.iter().map(|s| width(&s.content)).sum();
        items.push(Item {
            priority: 3,
            spans,
            w,
        });
    }
    if let Some(val) = selection {
        let text = fmt_score(val);
        let spans = vec![
            Span::styled("─ ", theme.orange()),
            Span::styled("selection ", theme.faint()),
            Span::styled(text, theme.ink()),
        ];
        let w = spans.iter().map(|s| width(&s.content)).sum();
        items.push(Item {
            priority: 1,
            spans,
            w,
        });
    }
    if let Some(val) = base {
        let text = fmt_score(val);
        let spans = vec![
            Span::styled("┄ ", theme.dim()),
            Span::styled("base ", theme.faint()),
            Span::styled(text, theme.faint()),
        ];
        let w = spans.iter().map(|s| width(&s.content)).sum();
        items.push(Item {
            priority: 0,
            spans,
            w,
        });
    }
    if let Some((val, at)) = best {
        let mut spans = vec![
            Span::styled("● ", theme.green()),
            Span::styled("best ", theme.faint()),
            Span::styled(fmt_score(val), theme.ink()),
        ];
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
        body + (count - 1) * 3 + 2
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
            spans.push(Span::raw("   "));
        }
        spans.extend(it.spans);
    }
    if !spans.is_empty() {
        spans.push(Span::styled(" ─", theme.border()));
    }
    Line::from(spans)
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

        // Place clean quarter landmarks (25% and 75%) when there is ample horizontal room.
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
    metrics: &RunMetrics,
    x_of: impl Fn(usize, &MetricPoint) -> f64,
) -> Option<MiniStrip> {
    let eps_pts: Vec<(f64, f64)> = metrics
        .history
        .iter()
        .enumerate()
        .filter_map(|(i, p)| p.episodes_per_sec.map(|v| (x_of(i, p), v)))
        .collect();
    if eps_pts.iter().any(|(_, v)| *v > 0.0) {
        let latest = metrics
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
            label: "ep/s",
            points: eps_pts,
            right_label: format!("{} ep/s", fmt_rate(latest)),
            floor,
        });
    }

    let diff_pts: Vec<(f64, f64)> = metrics
        .history
        .iter()
        .enumerate()
        .filter_map(|(i, p)| p.difference.map(|v| (x_of(i, p), v)))
        .collect();
    if !diff_pts.is_empty() {
        let latest = diff_pts.last().map(|(_, v)| *v).unwrap_or(0.0);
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
    let last_x = strip.points.last().map(|(x, _)| *x).unwrap_or(x_min);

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
        // Nearest sample at or before target_x (or closest overall).
        let val = strip
            .points
            .iter()
            .min_by(|a, b| (a.0 - target_x).abs().total_cmp(&(b.0 - target_x).abs()))
            .map(|(_, v)| *v)
            .unwrap_or(strip.floor);
        let norm = ((val - strip.floor) / span).clamp(0.0, 1.0);
        if norm <= 0.0 && strip.floor == 0.0 && val == 0.0 {
            bars.push('▁');
        } else {
            let idx = (norm * (MINI_BARS.len() - 1) as f64).round() as usize;
            bars.push(MINI_BARS[idx.min(MINI_BARS.len() - 1)]);
        }
    }

    let line = Line::from(vec![
        Span::styled(format!(" {:>label_w$} ", strip.label), theme.dim()),
        Span::styled(bars, theme.border()),
        Span::raw("  "),
        Span::styled(strip.right_label.clone(), theme.faint()),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn draw_pipeline_panel(
    frame: &mut Frame,
    state: &WatchState,
    area: Rect,
    theme: &Theme,
    spinner: &str,
) {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.border())
        .title_top(panel_title("Pipeline", theme));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width < 10 || inner.height < 2 {
        return;
    }

    let status = state
        .run
        .as_ref()
        .and_then(|r| r.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let current_stage = state
        .run
        .as_ref()
        .and_then(|r| r.get("stage"))
        .and_then(Value::as_str)
        .unwrap_or("");

    let active_idx = stage_position(current_stage, status);
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::raw(""));

    // Build stage tokens wrapped cleanly across available width.
    let room = inner.width.saturating_sub(4) as usize;
    let mut row_spans: Vec<Span<'static>> = vec![Span::raw("  ")];
    let mut row_w = 0usize;

    for (idx, (_, label)) in PIPELINE_STAGES.iter().enumerate() {
        let sep_w = if idx == 0 { 0 } else { 5 }; // "  →  "
        let (glyph, glyph_style, text_style) = if status == "succeeded" || current_stage == "done" {
            ("✓ ", theme.green(), theme.faint())
        } else if let Some(active) = active_idx {
            if idx < active {
                ("✓ ", theme.green(), theme.faint())
            } else if idx == active {
                match status {
                    "failed" => ("✗ ", theme.red(), theme.bold()),
                    "cancelled" => ("● ", theme.amber(), theme.bold()),
                    _ => (spinner, theme.accent(), theme.bold()),
                }
            } else {
                ("○ ", theme.dim(), theme.dim())
            }
        } else {
            ("○ ", theme.dim(), theme.dim())
        };
        let glyph_text = if glyph.ends_with(' ') {
            glyph.to_string()
        } else {
            format!("{glyph} ")
        };
        let token_w = width(&glyph_text) + width(label);
        if row_w > 0 && row_w + sep_w + token_w > room {
            lines.push(Line::from(row_spans));
            row_spans = vec![Span::raw("  ")];
            row_w = 0;
        } else if idx > 0 && row_w > 0 {
            row_spans.push(Span::styled("  →  ", theme.dim()));
            row_w += sep_w;
        }
        row_spans.push(Span::styled(glyph_text, glyph_style));
        row_spans.push(Span::styled((*label).to_string(), text_style));
        row_w += token_w;
    }
    if row_spans.len() > 1 {
        lines.push(Line::from(row_spans));
    }

    if let Some(msg) = state
        .run
        .as_ref()
        .and_then(|r| r.get("message"))
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
    {
        lines.push(Line::raw(""));
        for part in wrap_text(msg, room.max(12)) {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(part, theme.ink()),
            ]));
        }
    } else if state.run.is_none() {
        lines.push(Line::raw(""));
        lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(format!("Waiting for run {}…", state.run_id), theme.faint()),
        ]));
    }

    // Show recorded stage timestamps if present.
    let stages = extract_stage_rows(state.run.as_ref());
    if !stages.is_empty() && inner.height >= lines.len() as u16 + 3 {
        lines.push(Line::raw(""));
        for (ts, label) in stages.into_iter().rev().take(4).rev() {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(ts, theme.dim()),
                Span::raw("  "),
                Span::styled(label, theme.faint()),
            ]));
        }
    }

    frame.render_widget(Paragraph::new(lines), inner);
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
        .border_type(BorderType::Rounded)
        .border_style(theme.border())
        .title_top(panel_title("Checkpoints", theme));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 || inner.width < 10 {
        return;
    }

    let ckpts = state
        .metrics
        .as_ref()
        .map(|m| m.checkpoints.as_slice())
        .unwrap_or(&[]);
    if ckpts.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::raw(" "),
                Span::styled("No checkpoints yet", theme.dim()),
            ])),
            inner,
        );
        return;
    }

    let show_diff = inner.width >= 26 && ckpts.iter().any(|c| c.difference.is_some());
    let mut lines = Vec::new();
    let header = if show_diff {
        format!(" {:>5}  {:>8}  {:>8}", "iter", "score", "vs base")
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
            spans.push(Span::styled(" ★", theme.green()));
        }
        lines.push(Line::from(spans));
    }

    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_events_box(frame: &mut Frame, state: &WatchState, area: Rect, theme: &Theme) {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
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

fn draw_footer(frame: &mut Frame, state: &WatchState, area: Rect, theme: &Theme, spinner: &str) {
    let status = state
        .run
        .as_ref()
        .and_then(|r| r.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("");

    let right = if state.error.is_some() {
        Line::from(vec![
            Span::styled("● ", theme.red()),
            Span::styled("disconnected", theme.faint()),
        ])
        .right_aligned()
    } else {
        match status {
            "succeeded" => Line::from(vec![
                Span::styled("● ", theme.green()),
                Span::styled("finished", theme.faint()),
            ])
            .right_aligned(),
            "failed" => Line::from(vec![
                Span::styled("● ", theme.red()),
                Span::styled("failed", theme.faint()),
            ])
            .right_aligned(),
            "cancelled" => Line::from(vec![
                Span::styled("● ", theme.amber()),
                Span::styled("cancelled", theme.faint()),
            ])
            .right_aligned(),
            _ => Line::from(vec![
                Span::styled("● ", theme.green()),
                Span::styled("live", theme.faint()),
            ])
            .right_aligned(),
        }
    };

    let left = match &state.cancel {
        CancelPrompt::Confirming => Line::from(vec![
            Span::styled(format!("Cancel {}?  ", state.run_id), theme.amber()),
            Span::styled("y", theme.bold()),
            Span::styled(" confirm   ", theme.faint()),
            Span::styled("n", theme.bold()),
            Span::styled(" keep running", theme.faint()),
        ]),
        CancelPrompt::Sending => Line::from(vec![
            Span::styled(format!("{spinner} "), theme.accent()),
            Span::styled("Requesting cancellation…", theme.faint()),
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
                    spans.push(Span::raw("   "));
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
    let [header, _, status, _, body, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(5),
        Constraint::Length(1),
    ])
    .areas(area);

    draw_header(frame, state, header, theme);
    draw_status_row(frame, state, status, theme, spinner);

    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.border())
        .title_top(panel_title("Run Logs & Details", theme));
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
        Span::styled(" scroll   ", theme.dim()),
        Span::styled("l / Esc", theme.bold()),
        Span::styled(" chart   ", theme.dim()),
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

    if let Some(run) = &state.run {
        if let Some(msg) = run
            .get("message")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
        {
            lines.push(Line::from(vec![
                Span::raw(" "),
                Span::styled("Message", theme.bold()),
            ]));
            for part in wrap_text(msg, room) {
                lines.push(Line::from(vec![
                    Span::raw("   "),
                    Span::styled(part, theme.ink()),
                ]));
            }
            lines.push(Line::raw(""));
        }

        if let Some(res) = run.get("result").and_then(Value::as_object) {
            lines.push(Line::from(vec![
                Span::raw(" "),
                Span::styled("Result Summary", theme.bold()),
            ]));
            if let Some(v) = res.get("verdict").and_then(Value::as_str) {
                let (label, style) = match v {
                    "better" => ("Better than the current method", theme.green()),
                    "not_better" => (
                        "Not measurably better than the current method",
                        theme.amber(),
                    ),
                    "inconclusive" => ("Inconclusive", theme.faint()),
                    other => (other, theme.ink()),
                };
                lines.push(kv_line("Verdict", label.to_string(), style, theme));
            }
            if let Some(s) = finite_f64(res.get("policy_score")) {
                lines.push(kv_line("Model score", fmt_score(s), theme.ink(), theme));
            }
            if let Some(s) = finite_f64(res.get("baseline_score")) {
                lines.push(kv_line("Baseline score", fmt_score(s), theme.ink(), theme));
            }
            if let Some(diff) = finite_f64(res.get("difference")) {
                let text = match finite_f64(res.get("margin")) {
                    Some(m) => format!("{} ± {}", fmt_signed(diff), fmt_trim(m, 2)),
                    None => fmt_signed(diff),
                };
                lines.push(kv_line("Difference", text, theme.ink(), theme));
            }
            if let Some(sc) = res.get("scenarios").and_then(Value::as_u64) {
                lines.push(kv_line(
                    "Held-out scenarios",
                    sc.to_string(),
                    theme.ink(),
                    theme,
                ));
            }
            if let Some(gh) = finite_f64(res.get("gpu_hours")).filter(|h| *h > 0.0) {
                lines.push(kv_line(
                    "GPU-hours used",
                    fmt_trim(gh, 3),
                    theme.ink(),
                    theme,
                ));
            }
            if let Some(ch) = finite_f64(res.get("cpu_hours")).filter(|h| *h > 0.0) {
                lines.push(kv_line(
                    "CPU-hours used",
                    fmt_trim(ch, 3),
                    theme.ink(),
                    theme,
                ));
            }
            if let Some(qs) = res.get("questions").and_then(Value::as_array) {
                let qs: Vec<&str> = qs.iter().filter_map(Value::as_str).collect();
                if !qs.is_empty() {
                    lines.push(Line::raw(""));
                    lines.push(Line::from(vec![
                        Span::raw(" "),
                        Span::styled("Questions", theme.bold()),
                    ]));
                    for q in qs {
                        for part in wrap_text(&format!("- {q}"), room) {
                            lines.push(Line::from(vec![
                                Span::raw("   "),
                                Span::styled(part, theme.amber()),
                            ]));
                        }
                    }
                }
            }
            lines.push(Line::raw(""));
        }
    }

    let events = collect_event_lines(state);
    if !events.is_empty() {
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled("Events", theme.bold()),
        ]));
        for (ts, msg) in events {
            lines.push(Line::from(vec![
                Span::raw("   "),
                Span::styled(ts, theme.dim()),
                Span::raw("  "),
                Span::styled(msg, theme.ink()),
            ]));
        }
        lines.push(Line::raw(""));
    }

    if let Some(metrics) = &state.metrics {
        if !metrics.checkpoints.is_empty() {
            lines.push(Line::from(vec![
                Span::raw(" "),
                Span::styled("Checkpoints", theme.bold()),
            ]));
            for c in &metrics.checkpoints {
                let name = c
                    .name
                    .clone()
                    .or_else(|| c.round.map(|r| format!("round-{r}")))
                    .or_else(|| c.step.map(|s| format!("step-{s}")))
                    .unwrap_or_else(|| "-".into());
                let score = c.score.map(fmt_score).unwrap_or_else(|| "-".into());
                let diff = c
                    .difference
                    .map(|d| format!(" ({} vs base)", fmt_signed(d)))
                    .unwrap_or_default();
                let mut spans = vec![
                    Span::raw("   "),
                    Span::styled(format!("{name:<12}"), theme.faint()),
                    Span::styled(score, if c.best { theme.bold() } else { theme.ink() }),
                    Span::styled(diff, if c.best { theme.green() } else { theme.faint() }),
                ];
                if c.best {
                    spans.push(Span::styled(" ★ best", theme.green()));
                }
                lines.push(Line::from(spans));
            }
        }
    }

    if lines.is_empty() {
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled("No logs or details yet.", theme.dim()),
        ]));
    }
    lines
}

fn kv_line(k: &str, v: String, style: Style, theme: &Theme) -> Line<'static> {
    Line::from(vec![
        Span::raw("   "),
        Span::styled(format!("{k:<20}"), theme.faint()),
        Span::styled(v, style),
    ])
}

fn draw_help_overlay(frame: &mut Frame, area: Rect, theme: &Theme) {
    let w = 52u16.min(area.width.saturating_sub(4));
    let h = 13u16.min(area.height.saturating_sub(2));
    let rect = Rect {
        x: area.x + (area.width.saturating_sub(w)) / 2,
        y: area.y + (area.height.saturating_sub(h)) / 2,
        width: w,
        height: h,
    };
    frame.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.accent())
        .title_top(Line::styled(" Watch Shortcuts ", theme.bold()));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let rows = [
        ("q / Esc", "Detach (run continues on server)"),
        ("c", "Cancel the active run (confirms first)"),
        ("l", "Toggle full Logs & Run Details view"),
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
// Helpers: timing, stages, events, number formatting
// ---------------------------------------------------------------------------

fn compute_elapsed_seconds(state: &WatchState) -> f64 {
    let finished_run = state.is_finished();
    if let Some(wall) = state.metrics.as_ref().and_then(|m| m.wall_seconds) {
        if finished_run || state.ended {
            return wall;
        }
        return wall + state.last_poll_at.elapsed().as_secs_f64();
    }
    if let Some(run) = &state.run {
        let start = run
            .get("started_at")
            .and_then(Value::as_str)
            .or_else(|| run.get("created_at").and_then(Value::as_str))
            .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok());
        if finished_run {
            let end = run
                .get("finished_at")
                .and_then(Value::as_str)
                .or_else(|| run.get("updated_at").and_then(Value::as_str))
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

fn compute_stage_elapsed_seconds(state: &WatchState) -> Option<f64> {
    if let (Some(wall), Some(metrics)) = (
        state.metrics.as_ref().and_then(|m| m.wall_seconds),
        state.metrics.as_ref(),
    ) {
        if let Some(stage_start) = metrics
            .events
            .iter()
            .rev()
            .find(|e| e.kind.as_deref() == Some("stage"))
            .and_then(|e| e.elapsed_seconds)
        {
            if wall >= stage_start {
                let live_add = if state.ended {
                    0.0
                } else {
                    state.last_poll_at.elapsed().as_secs_f64()
                };
                return Some((wall - stage_start) + live_add);
            }
        }
    }
    if let Some(run) = &state.run {
        let stage = run.get("stage").and_then(Value::as_str);
        let stage_at = run
            .get("stages")
            .and_then(Value::as_array)
            .and_then(|items| {
                items.iter().rev().find(|s| {
                    stage.is_some_and(|st| s.get("stage").and_then(Value::as_str) == Some(st))
                })
            })
            .and_then(|s| s.get("at"))
            .and_then(Value::as_str)
            .and_then(|t| OffsetDateTime::parse(t, &Rfc3339).ok());
        let updated = run
            .get("updated_at")
            .and_then(Value::as_str)
            .and_then(|t| OffsetDateTime::parse(t, &Rfc3339).ok());
        if let (Some(sa), Some(up)) = (stage_at, updated) {
            if up >= sa {
                return Some((up - sa).as_seconds_f64());
            }
        }
    }
    Some(state.last_stage_at.elapsed().as_secs_f64())
}

fn stage_position(stage: &str, status: &str) -> Option<usize> {
    let normalized = if stage == "preparing" {
        "queued"
    } else {
        stage
    };
    PIPELINE_STAGES
        .iter()
        .position(|(code, _)| *code == normalized)
        .or_else(|| (status == "queued").then_some(0))
}

fn stage_index(stage: &str, status: &str) -> Option<usize> {
    if status == "succeeded" || stage == "done" {
        return Some(PIPELINE_STAGES.len());
    }
    stage_position(stage, status).map(|idx| idx + 1)
}

fn extract_stage_rows(run: Option<&Value>) -> Vec<(String, String)> {
    let Some(stages) = run.and_then(|r| r.get("stages")).and_then(Value::as_array) else {
        return Vec::new();
    };
    let first_ts = stages
        .first()
        .and_then(|s| s.get("at"))
        .and_then(Value::as_str)
        .and_then(|t| OffsetDateTime::parse(t, &Rfc3339).ok());

    stages
        .iter()
        .filter_map(|step| {
            let code = step.get("stage")?.as_str()?;
            let at = step.get("at")?.as_str()?;
            let ts = match (first_ts, OffsetDateTime::parse(at, &Rfc3339).ok()) {
                (Some(first), Some(cur)) if cur >= first => {
                    fmt_mm_ss((cur - first).as_seconds_f64())
                }
                (_, Some(cur)) => {
                    let u = cur.to_offset(UtcOffset::UTC);
                    format!("{:02}:{:02}", u.hour(), u.minute())
                }
                _ => at.to_string(),
            };
            Some((ts, format!("Stage: {}", stage_label(code))))
        })
        .collect()
}

fn collect_event_lines(state: &WatchState) -> Vec<(String, String)> {
    if let Some(metrics) = &state.metrics {
        if !metrics.events.is_empty() {
            return metrics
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
    extract_stage_rows(state.run.as_ref())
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

fn fmt_score(val: f64) -> String {
    let abs = val.abs();
    if abs >= 1000.0 {
        format!("{val:.0}")
    } else if abs >= 10.0 {
        format!("{val:.1}")
    } else {
        fmt_trim(val, 4)
    }
}

fn fmt_signed(val: f64) -> String {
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

fn fmt_rate(val: f64) -> String {
    if val >= 1000.0 {
        format!("{:.1}k", val / 1000.0)
    } else if val >= 10.0 {
        format!("{val:.0}")
    } else {
        fmt_trim(val, 1)
    }
}

fn fmt_compact_count(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

fn fmt_hours(val: f64) -> String {
    let trimmed = fmt_trim(val, 2);
    if !trimmed.contains('.') {
        format!("{trimmed}.0")
    } else {
        trimmed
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

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::KeyEventState;
    use ratatui::Terminal;
    use serde_json::json;

    fn key(code: KeyCode) -> KeyEvent {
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
            .draw(|frame| draw(frame, state, &Theme::truecolor(), "⠋"))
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

    fn sample_active_run() -> Value {
        let metrics = json!({
            "iteration": 48,
            "total_iterations": 64,
            "round": 6,
            "total_rounds": 8,
            "episodes": 76800,
            "steps": 1440,
            "wall_seconds": 312.4,
            "episodes_per_sec": 245.8,
            "eta_seconds": 104.1,
            "gpu_hours_used": 1.38,
            "cpu_hours_used": 0.0,
            "best": {"round": 6, "step": 48, "score": -818.4, "difference": 93.6},
            "history": [
                {"step": 0, "round": 0, "elapsed_seconds": 4.2, "policy_score": -942.0, "baseline_score": -912.0, "selection_score": -948.5, "difference": -30.0, "margin": 29.0, "episodes": 0, "episodes_per_sec": 0.0},
                {"step": 16, "round": 2, "elapsed_seconds": 102.0, "policy_score": -904.0, "baseline_score": -912.0, "selection_score": -910.2, "difference": 8.0, "margin": 26.0, "episodes": 24000, "episodes_per_sec": 252.0},
                {"step": 32, "round": 4, "elapsed_seconds": 206.0, "policy_score": -856.0, "baseline_score": -912.0, "selection_score": -864.0, "difference": 56.0, "margin": 25.0, "episodes": 50400, "episodes_per_sec": 249.0},
                {"step": 48, "round": 6, "elapsed_seconds": 312.4, "policy_score": -818.4, "baseline_score": -912.0, "selection_score": -824.5, "difference": 93.6, "margin": 24.0, "episodes": 76800, "episodes_per_sec": 245.8}
            ],
            "checkpoints": [
                {"name": "round-0", "round": 0, "step": 0, "score": -942.0, "difference": -30.0, "best": false, "at": "2026-12-16T08:02:04Z"},
                {"name": "round-6", "round": 6, "step": 48, "score": -818.4, "difference": 93.6, "best": true, "at": "2026-12-16T08:07:12Z"}
            ],
            "events": [
                {"at": "2026-12-16T08:02:04Z", "elapsed_seconds": 4.2, "kind": "stage", "message": "Training started"},
                {"at": "2026-12-16T08:07:12Z", "elapsed_seconds": 312.4, "kind": "eval", "message": "Eval round 6: score -818.4 (+93.6 vs baseline)"}
            ]
        });
        json!({
            "id": "run-7c41",
            "task_id": "task-9d70",
            "task_name": "Delivery routing",
            "world_id": "valecrest-vans",
            "status": "running",
            "stage": "training",
            "progress": 74,
            "message": "Training: 75% of the planned practice is done.",
            "max_gpu_hours": 4.0,
            "profile": "balanced",
            "cancel_requested": false,
            "result": null,
            "stages": [
                {"stage": "queued", "at": "2026-12-16T08:02:00Z"},
                {"stage": "training", "at": "2026-12-16T08:02:04Z"}
            ],
            "created_via": "api_key",
            "created_by": "maya@valecrest.example",
            "created_at": "2026-12-16T08:02:00Z",
            "started_at": "2026-12-16T08:02:00Z",
            "finished_at": null,
            "updated_at": "2026-12-16T08:07:12Z",
            "metrics": metrics
        })
    }

    #[test]
    fn braille_canvas_maps_subpixels_and_isolates_layers() {
        let mut canvas = BrailleCanvas::new(2, 1);
        // Same-layer dots combine cleanly in cell (0, 0).
        canvas.set(0, 0, Layer::Policy);
        canvas.set(1, 3, Layer::Policy);
        // Higher-priority layer in cell (1, 0) renders only its own dots (no color bleeding).
        canvas.set(2, 0, Layer::Selection);
        canvas.set(3, 3, Layer::Policy);

        let lines = canvas.into_lines(&Theme::truecolor());
        let expected_cell0 = char::from_u32(0x2800 + 0x01 + 0x80).unwrap();
        let expected_cell1 = char::from_u32(0x2800 + 0x80).unwrap();
        assert_eq!(
            lines[0].spans[0].content,
            format!("{expected_cell0}{expected_cell1}")
        );
    }

    #[test]
    fn nice_y_bounds_snaps_to_clean_round_intervals() {
        let (lo, hi) = nice_y_bounds(-952.0, -812.0);
        assert_eq!(lo, -960.0);
        assert_eq!(hi, -800.0);
        assert_eq!((lo + hi) / 2.0, -880.0);
    }

    #[test]
    fn dashboard_renders_braille_chart_legend_bars_checkpoints_and_events_at_120x36() {
        let mut state = WatchState::new(1, "run-7c41".into(), false);
        state.update_run(sample_active_run());
        let frame = render(&state, 120, 36);

        let has_braille = frame
            .chars()
            .any(|c| ('\u{2801}'..='\u{28FF}').contains(&c));
        assert!(
            has_braille,
            "expected Unicode Braille dots in chart:\n{frame}"
        );
        for expected in [
            "Delivery routing",
            "run-7c41",
            "2026-12-16 08:02 UTC",
            "balanced",
            "4.0 GPU-h",
            "Training",
            "round 6/8",
            "48 / 64",
            "1.38 / 4.0 GPU-h",
            "76.8k episodes",
            "246 ep/s",
            "ETA 1m 44s",
            "Score",
            "policy -818.4",
            "selection -824.5",
            "base -912.0",
            "best -818.4 @ 48",
            "ep/s",
            "Checkpoints",
            "+93.6 ★",
            "Events",
            "05:12",
            "Eval round 6",
            "q detach",
            "c cancel",
            "l logs",
            "? help",
            "● live",
        ] {
            assert!(frame.contains(expected), "missing {expected:?}:\n{frame}");
        }
    }

    #[test]
    fn dashboard_compacts_cleanly_at_narrow_76x22() {
        let mut state = WatchState::new(1, "run-7c41".into(), false);
        state.update_run(sample_active_run());
        let frame = render(&state, 76, 22);

        assert!(frame.contains("Delivery routing"), "{frame}");
        assert!(frame.contains("Score"), "{frame}");
        assert!(frame.contains("q detach"), "{frame}");
        assert!(
            frame
                .chars()
                .any(|c| ('\u{2801}'..='\u{28FF}').contains(&c)),
            "narrow chart should still render Braille:\n{frame}"
        );
    }

    #[test]
    fn pre_training_pipeline_renders_without_fabricating_numbers() {
        let mut state = WatchState::new(1, "run-prep".into(), false);
        state.update_run(json!({
            "id": "run-prep",
            "task_name": "Order dispatch",
            "status": "running",
            "stage": "building",
            "progress": 18,
            "message": "Preparing the task environment from the data.",
            "max_gpu_hours": 2.0,
            "stages": [
                {"stage": "queued", "at": "2026-12-16T08:00:00Z"},
                {"stage": "planning", "at": "2026-12-16T08:00:05Z"},
                {"stage": "building", "at": "2026-12-16T08:00:18Z"}
            ],
            "created_via": "console",
            "created_at": "2026-12-16T08:00:00Z",
            "started_at": "2026-12-16T08:00:00Z",
            "updated_at": "2026-12-16T08:00:30Z"
        }));
        let frame = render(&state, 100, 30);
        for want in [
            "Pipeline",
            "✓ Queued",
            "✓ Planning",
            "Building",
            "○ Validating",
            "○ Training",
            "Preparing the task environment from the data.",
            "stage  18%",
            "2.0 GPU-h cap",
            "Stage: Building",
        ] {
            assert!(frame.contains(want), "missing {want:?}:\n{frame}");
        }
        assert!(
            !frame.contains("ep/s"),
            "must not fabricate throughput:\n{frame}"
        );
        assert!(
            !frame.contains("episodes"),
            "must not fabricate episodes:\n{frame}"
        );
        assert!(!frame.contains("ETA"), "must not fabricate ETA:\n{frame}");
    }

    #[test]
    fn interactive_state_transitions_work_for_cancel_logs_help_and_detach() {
        let mut state = WatchState::new(1, "run-7c41".into(), false);
        state.update_run(sample_active_run());

        // Help toggle and Esc closes overlay without detaching.
        assert_eq!(state.handle_key(key(KeyCode::Char('?'))), WatchAction::None);
        assert_eq!(state.panel, WatchPanelMode::Help);
        let help_frame = render(&state, 100, 30);
        assert!(help_frame.contains("Watch Shortcuts"), "{help_frame}");
        assert_eq!(state.handle_key(key(KeyCode::Char('q'))), WatchAction::None);
        assert_eq!(state.panel, WatchPanelMode::Dashboard);

        // Logs toggle, scroll, and Esc returns to Dashboard.
        assert_eq!(state.handle_key(key(KeyCode::Char('l'))), WatchAction::None);
        assert_eq!(state.panel, WatchPanelMode::Logs { scroll: 0 });
        assert_eq!(state.handle_key(key(KeyCode::Down)), WatchAction::None);
        assert_eq!(state.panel, WatchPanelMode::Logs { scroll: 1 });
        let logs_frame = render(&state, 100, 30);
        assert!(logs_frame.contains("Run Logs & Details"), "{logs_frame}");
        assert_eq!(state.handle_key(key(KeyCode::Esc)), WatchAction::None);
        assert_eq!(state.panel, WatchPanelMode::Dashboard);

        // Cancel prompt: c -> Confirming, n -> None, c -> y -> RequestCancel.
        assert_eq!(state.handle_key(key(KeyCode::Char('c'))), WatchAction::None);
        assert_eq!(state.cancel, CancelPrompt::Confirming);
        let confirm_frame = render(&state, 100, 30);
        assert!(
            confirm_frame.contains("Cancel run-7c41?"),
            "{confirm_frame}"
        );
        assert_eq!(state.handle_key(key(KeyCode::Char('n'))), WatchAction::None);
        assert_eq!(state.cancel, CancelPrompt::None);

        assert_eq!(state.handle_key(key(KeyCode::Char('c'))), WatchAction::None);
        assert_eq!(
            state.handle_key(key(KeyCode::Char('y'))),
            WatchAction::RequestCancel
        );
        assert_eq!(state.cancel, CancelPrompt::Sending);

        state.apply_cancel_ok(
            json!({"id": "run-7c41", "status": "running", "cancel_requested": true}),
        );
        assert!(matches!(
            state.cancel,
            CancelPrompt::Notice { error: false, .. }
        ));

        // Dismiss notice then detach with q.
        assert_eq!(state.handle_key(key(KeyCode::Esc)), WatchAction::None);
        assert_eq!(
            state.handle_key(key(KeyCode::Char('q'))),
            WatchAction::Detach
        );
    }

    #[test]
    fn finished_standalone_dashboard_shows_verdict_details_and_closes_on_enter() {
        let mut state = WatchState::new(1, "run-7c41".into(), true);
        let mut run = sample_active_run();
        run["status"] = json!("succeeded");
        run["stage"] = json!("done");
        run["progress"] = json!(100);
        run["result"] = json!({
            "verdict": "better",
            "policy_score": -812.0,
            "baseline_score": -912.0,
            "difference": 100.0,
            "margin": 24.0,
            "scenarios": 64,
            "gpu_hours": 1.9
        });
        state.update_run(run);

        let frame = render(&state, 120, 36);
        for want in [
            "● Better",
            "✓ Finished",
            "+100.0 ± 24 vs baseline",
            "q / Enter close",
            "l details",
            "● finished",
        ] {
            assert!(frame.contains(want), "missing {want:?}:\n{frame}");
        }
        assert!(
            !frame.contains("c cancel"),
            "finished run should not offer cancel:\n{frame}"
        );
        assert!(
            !frame.contains("ETA "),
            "finished run should not show ETA:\n{frame}"
        );

        // Toggle details view and confirm result summary appears.
        assert_eq!(state.handle_key(key(KeyCode::Char('l'))), WatchAction::None);
        let details = render(&state, 120, 36);
        for want in [
            "Result Summary",
            "Better than the current method",
            "-812.0",
            "+100.0 ± 24",
            "64",
        ] {
            assert!(
                details.contains(want),
                "missing {want:?} in details:\n{details}"
            );
        }

        // Esc closes details; Enter then closes finished standalone dashboard.
        assert_eq!(state.handle_key(key(KeyCode::Esc)), WatchAction::None);
        assert_eq!(state.handle_key(key(KeyCode::Enter)), WatchAction::Detach);
    }

    #[test]
    fn cpu_hours_shows_info_row_without_fake_gpu_bar() {
        let mut state = WatchState::new(1, "run-cpu".into(), false);
        state.update_run(json!({
            "id": "run-cpu",
            "task_name": "Fast heuristic",
            "status": "running",
            "stage": "training",
            "progress": 50,
            "max_gpu_hours": 2.0,
            "metrics": {
                "iteration": 10,
                "total_iterations": 20,
                "episodes": 5000,
                "gpu_hours_used": 0.0,
                "cpu_hours_used": 0.42
            }
        }));
        let frame = render(&state, 100, 26);
        assert!(frame.contains("0.42 CPU-h"), "{frame}");
        assert!(frame.contains("5.0k episodes"), "{frame}");
        assert!(!frame.contains("0 / 2 GPU-h"), "{frame}");
    }
}
