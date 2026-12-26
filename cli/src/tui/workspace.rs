//! Interactive Always-On `Projects -> Experiences` master-detail workspace.
//!
//! Default TUI screen when signed in. Displays a workspace overview, plain-language status,
//! compact live training telemetry, clarifying questions when `needs_input`, an update
//! journal, and inline Update / Test Decide composers.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Wrap};
use ratatui::Frame;
use serde_json::{json, Value};
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::app::{Input, Tone};
use super::board::{self, Figure, Standing};
use super::theme::Theme;
use super::watch::{
    fmt_compact_count, fmt_duration_compact, fmt_latency_ms, fmt_rate, fmt_score, fmt_signed,
    mini_braille_lines, stage_rail_line, TrainingMetrics,
};
use crate::commands::usage::TokenUsageReport;
use crate::opaque::{
    default_summary_for_stage, sanitize_experience_decision, sanitize_experience_status,
    sanitize_experience_summary, sanitize_experience_update_item, sanitize_project, stage_label,
};
use crate::output::{cell, format_relative_time, format_short_utc, format_tokens_compact};
use crate::update::UpdateBanner;

const PROJECT_EMPTY_PHRASE: &str = "Project ready. Waiting for its first experience.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Projects,
    Experiences,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceMode {
    Browse,
    ComposeUpdate(Input),
    ComposeDecide(Input),
}

#[derive(Debug, Clone, PartialEq)]
pub enum WorkspaceAction {
    None,
    Quit,
    OpenHome {
        prefill: Option<String>,
    },
    OpenUsage,
    Reload,
    LoadExperience(String),
    WatchExperience(String),
    SendUpdate {
        experience_id: String,
        message: String,
        kind: String,
    },
    TogglePause {
        experience_id: String,
        action: String,
    },
    TestDecide {
        experience_id: String,
        state: Value,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceState {
    pub projects: Vec<Value>,
    pub experiences: Vec<Value>,
    pub selected_project: usize,
    pub selected_experience: usize,
    pub focus: Focus,
    pub detail: Option<Value>,
    pub updates: Vec<Value>,
    pub last_decision: Option<Value>,
    pub token_usage: Option<TokenUsageReport>,
    pub loading: bool,
    pub busy: bool,
    pub notice: Option<(Tone, String)>,
    pub mode: WorkspaceMode,
}

impl WorkspaceState {
    pub fn new() -> Self {
        Self {
            projects: Vec::new(),
            experiences: Vec::new(),
            selected_project: 0,
            selected_experience: 0,
            focus: Focus::Projects,
            detail: None,
            updates: Vec::new(),
            last_decision: None,
            token_usage: None,
            loading: true,
            busy: false,
            notice: None,
            mode: WorkspaceMode::Browse,
        }
    }

    pub fn current_project_id(&self) -> Option<&str> {
        self.projects
            .get(self.selected_project)
            .and_then(|p| p.get("project_id").or_else(|| p.get("id")))
            .and_then(Value::as_str)
    }

    pub fn listed_experiences(&self) -> Vec<&Value> {
        if self.projects.is_empty() {
            return self.experiences.iter().collect();
        }
        self.experiences
            .iter()
            .filter(|e| {
                let Some(pid) = e.get("project_id").and_then(Value::as_str) else {
                    return false;
                };
                self.projects.iter().any(|p| {
                    p.get("project_id")
                        .or_else(|| p.get("id"))
                        .and_then(Value::as_str)
                        == Some(pid)
                })
            })
            .collect()
    }

    pub fn visible_experiences(&self) -> Vec<&Value> {
        if let Some(pid) = self.current_project_id() {
            self.experiences
                .iter()
                .filter(|e| e.get("project_id").and_then(Value::as_str) == Some(pid))
                .collect()
        } else {
            self.experiences.iter().collect()
        }
    }

    pub fn current_experience(&self) -> Option<&Value> {
        let visible = self.visible_experiences();
        visible.get(self.selected_experience).copied()
    }

    pub fn current_experience_id(&self) -> Option<String> {
        self.current_experience()
            .and_then(|e| {
                e.get("experience_id")
                    .or_else(|| e.get("id"))
                    .and_then(Value::as_str)
            })
            .map(String::from)
    }

    pub fn active_detail(&self) -> Option<&Value> {
        let selected_id = self.current_experience_id();
        match (&self.detail, selected_id.as_deref()) {
            (Some(detail), Some(id))
                if detail.get("experience_id").and_then(Value::as_str) == Some(id) =>
            {
                Some(detail)
            }
            _ => self.current_experience(),
        }
    }

    #[cfg(test)]
    pub fn apply_loaded(
        &mut self,
        projects: Vec<Value>,
        experiences: Vec<Value>,
    ) -> Option<String> {
        self.apply_loaded_with_usage(projects, experiences, None)
    }

    pub fn apply_loaded_with_usage(
        &mut self,
        projects: Vec<Value>,
        experiences: Vec<Value>,
        token_usage: Option<TokenUsageReport>,
    ) -> Option<String> {
        self.loading = false;
        self.projects = projects.iter().map(sanitize_project).collect();
        self.experiences = experiences
            .iter()
            .map(sanitize_experience_summary)
            .collect();
        self.token_usage = token_usage;
        if self.selected_project >= self.projects.len() {
            self.selected_project = 0;
        }
        let vis_len = self.visible_experiences().len();
        if self.selected_experience >= vis_len {
            self.selected_experience = 0;
        }
        if !self.experiences.is_empty() && self.projects.len() <= 1 {
            self.focus = Focus::Experiences;
        }
        self.current_experience_id()
    }

    pub fn apply_error(&mut self, error: String) {
        self.loading = false;
        self.busy = false;
        self.notice = Some((Tone::Error, error));
    }

    pub fn apply_experience_loaded(
        &mut self,
        experience_id: &str,
        status: Value,
        updates: Vec<Value>,
    ) {
        self.busy = false;
        let clean = sanitize_experience_status(&status);
        let clean_updates: Vec<Value> = updates
            .iter()
            .map(sanitize_experience_update_item)
            .collect();
        self.sync_experience_in_list(&clean);
        if self.current_experience_id().as_deref() == Some(experience_id) {
            self.detail = Some(clean);
            self.updates = clean_updates;
        }
    }

    pub fn apply_state_changed(&mut self, experience_id: &str, status: Value) {
        self.busy = false;
        let clean = sanitize_experience_status(&status);
        let label = stage_label(&cell(clean.get("stage"), ""));
        self.sync_experience_in_list(&clean);
        if self.current_experience_id().as_deref() == Some(experience_id) {
            self.detail = Some(clean);
        }
        self.notice = Some((Tone::Done, format!("Experience is now {label}.")));
    }

    pub fn apply_update_sent(&mut self, experience_id: &str, response: Value) {
        self.busy = false;
        let clean_resp = crate::opaque::sanitize_experience_update_response(&response);
        if self.current_experience_id().as_deref() == Some(experience_id) {
            if let Some(detail) = self.detail.as_mut().and_then(Value::as_object_mut) {
                for key in ["stage", "summary"] {
                    if let Some(val) = clean_resp.get(key) {
                        detail.insert(key.to_string(), val.clone());
                    }
                }
            }
        }
        self.sync_experience_in_list(&clean_resp);
        self.notice = Some((Tone::Done, "Update sent.".into()));
    }

    pub fn apply_decide_result(&mut self, experience_id: &str, decision: Value) {
        self.busy = false;
        if self.current_experience_id().as_deref() == Some(experience_id) {
            self.last_decision = Some(sanitize_experience_decision(&decision));
        }
        self.notice = Some((Tone::Done, "Answer received.".into()));
    }

    fn sync_experience_in_list(&mut self, status: &Value) {
        let Some(id) = status.get("experience_id").and_then(Value::as_str) else {
            return;
        };
        if let Some(item) = self.experiences.iter_mut().find(|e| {
            e.get("experience_id")
                .or_else(|| e.get("id"))
                .and_then(Value::as_str)
                == Some(id)
        }) {
            if let (Some(dst), Some(src)) = (item.as_object_mut(), status.as_object()) {
                for key in [
                    "stage",
                    "summary",
                    "serving",
                    "served",
                    "improvement",
                    "updated_at",
                ] {
                    if let Some(val) = src.get(key) {
                        dst.insert(key.to_string(), val.clone());
                    }
                }
                if let Some(live) = status.pointer("/serving/live").and_then(Value::as_bool) {
                    dst.insert("served".to_string(), json!(live));
                }
            }
        }
    }

    pub fn paste(&mut self, text: &str) {
        match &mut self.mode {
            WorkspaceMode::ComposeUpdate(input) | WorkspaceMode::ComposeDecide(input) => {
                input.insert_str(text);
            }
            WorkspaceMode::Browse => {}
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> WorkspaceAction {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('q') {
            return WorkspaceAction::Quit;
        }
        match self.mode.clone() {
            WorkspaceMode::ComposeUpdate(mut input) => {
                match key.code {
                    KeyCode::Esc => {
                        self.mode = WorkspaceMode::Browse;
                        return WorkspaceAction::None;
                    }
                    KeyCode::Enter => {
                        let message = input.text.trim().to_string();
                        if message.is_empty() {
                            self.notice =
                                Some((Tone::Error, "Type an update message first.".into()));
                            self.mode = WorkspaceMode::ComposeUpdate(input);
                            return WorkspaceAction::None;
                        }
                        self.mode = WorkspaceMode::Browse;
                        if let Some(id) = self.current_experience_id() {
                            let is_answer = self
                                .active_detail()
                                .and_then(|d| d.get("stage"))
                                .and_then(Value::as_str)
                                == Some("needs_input");
                            self.busy = true;
                            self.notice = Some((Tone::Note, "Sending update…".into()));
                            return WorkspaceAction::SendUpdate {
                                experience_id: id,
                                message,
                                kind: if is_answer {
                                    "answer".into()
                                } else {
                                    "progress".into()
                                },
                            };
                        }
                        return WorkspaceAction::None;
                    }
                    KeyCode::Backspace => input.backspace(),
                    KeyCode::Delete => input.delete(),
                    KeyCode::Left => input.left(),
                    KeyCode::Right => input.right(),
                    KeyCode::Home => input.home(),
                    KeyCode::End => input.end(),
                    KeyCode::Char('u') if ctrl => input.clear(),
                    KeyCode::Char(c) if !ctrl => input.insert(c),
                    _ => {}
                }
                self.mode = WorkspaceMode::ComposeUpdate(input);
                WorkspaceAction::None
            }
            WorkspaceMode::ComposeDecide(mut input) => {
                match key.code {
                    KeyCode::Esc => {
                        self.mode = WorkspaceMode::Browse;
                        return WorkspaceAction::None;
                    }
                    KeyCode::Enter => {
                        let raw = input.text.trim();
                        let parsed = match serde_json::from_str::<Value>(raw) {
                            Ok(val) if val.is_object() => val,
                            _ => {
                                self.notice = Some((
                                    Tone::Error,
                                    "Enter a JSON object for state, e.g. {\"queue\": 3}.".into(),
                                ));
                                self.mode = WorkspaceMode::ComposeDecide(input);
                                return WorkspaceAction::None;
                            }
                        };
                        self.mode = WorkspaceMode::Browse;
                        if let Some(id) = self.current_experience_id() {
                            self.busy = true;
                            self.notice = Some((Tone::Note, "Asking for an answer…".into()));
                            return WorkspaceAction::TestDecide {
                                experience_id: id,
                                state: parsed,
                            };
                        }
                        return WorkspaceAction::None;
                    }
                    KeyCode::Backspace => input.backspace(),
                    KeyCode::Delete => input.delete(),
                    KeyCode::Left => input.left(),
                    KeyCode::Right => input.right(),
                    KeyCode::Home => input.home(),
                    KeyCode::End => input.end(),
                    KeyCode::Char('u') if ctrl => input.clear(),
                    KeyCode::Char(c) if !ctrl => input.insert(c),
                    _ => {}
                }
                self.mode = WorkspaceMode::ComposeDecide(input);
                WorkspaceAction::None
            }
            WorkspaceMode::Browse => self.handle_browse_key(key, ctrl),
        }
    }

    fn handle_browse_key(&mut self, key: KeyEvent, ctrl: bool) -> WorkspaceAction {
        match key.code {
            KeyCode::Char('c') if ctrl => WorkspaceAction::Quit,
            KeyCode::Tab | KeyCode::BackTab => {
                self.focus = match self.focus {
                    Focus::Projects => Focus::Experiences,
                    Focus::Experiences => Focus::Projects,
                };
                WorkspaceAction::None
            }
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
            KeyCode::Char('r') => {
                self.loading = true;
                self.notice = Some((Tone::Note, "Refreshing workspace…".into()));
                WorkspaceAction::Reload
            }
            KeyCode::Char('w') => {
                if let Some(id) = self.current_experience_id() {
                    return WorkspaceAction::WatchExperience(id);
                }
                WorkspaceAction::None
            }
            KeyCode::Enter => {
                if self.focus == Focus::Experiences {
                    if let Some(id) = self.current_experience_id() {
                        return WorkspaceAction::WatchExperience(id);
                    }
                } else if !self.visible_experiences().is_empty() {
                    self.focus = Focus::Experiences;
                }
                WorkspaceAction::None
            }
            KeyCode::Char('u') => {
                if self.current_experience_id().is_some() {
                    self.notice = None;
                    self.mode = WorkspaceMode::ComposeUpdate(Input::default());
                }
                WorkspaceAction::None
            }
            KeyCode::Char('t') => {
                if self.current_experience_id().is_some() {
                    self.notice = None;
                    let mut input = Input::default();
                    input.set("{}");
                    self.mode = WorkspaceMode::ComposeDecide(input);
                }
                WorkspaceAction::None
            }
            KeyCode::Char('p') => {
                if let Some(id) = self.current_experience_id() {
                    let stage = self
                        .active_detail()
                        .and_then(|d| d.get("stage"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let action = if stage == "paused" { "resume" } else { "pause" };
                    self.busy = true;
                    self.notice = Some((
                        Tone::Note,
                        if action == "resume" {
                            "Resuming experience…".into()
                        } else {
                            "Pausing experience…".into()
                        },
                    ));
                    return WorkspaceAction::TogglePause {
                        experience_id: id,
                        action: action.into(),
                    };
                }
                WorkspaceAction::None
            }
            KeyCode::Char('g') => WorkspaceAction::OpenUsage,
            KeyCode::Char('/') => WorkspaceAction::OpenHome {
                prefill: Some("/".into()),
            },
            KeyCode::Char('c') | KeyCode::Esc => WorkspaceAction::OpenHome { prefill: None },
            _ => WorkspaceAction::None,
        }
    }

    fn move_selection(&mut self, delta: isize) -> WorkspaceAction {
        match self.focus {
            Focus::Projects => {
                if self.projects.is_empty() {
                    return WorkspaceAction::None;
                }
                let len = self.projects.len() as isize;
                let next = (self.selected_project as isize + delta).rem_euclid(len) as usize;
                if next != self.selected_project {
                    self.selected_project = next;
                    self.selected_experience = 0;
                    self.detail = None;
                    self.updates.clear();
                    self.last_decision = None;
                    if let Some(id) = self.current_experience_id() {
                        return WorkspaceAction::LoadExperience(id);
                    }
                }
            }
            Focus::Experiences => {
                let vis_len = self.visible_experiences().len();
                if vis_len == 0 {
                    return WorkspaceAction::None;
                }
                let len = vis_len as isize;
                let next = (self.selected_experience as isize + delta).rem_euclid(len) as usize;
                if next != self.selected_experience {
                    self.selected_experience = next;
                    self.detail = None;
                    self.updates.clear();
                    self.last_decision = None;
                    if let Some(id) = self.current_experience_id() {
                        return WorkspaceAction::LoadExperience(id);
                    }
                }
            }
        }
        WorkspaceAction::None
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

fn stage_style(stage: &str, theme: &Theme) -> Style {
    match stage {
        "ready" => theme.green(),
        "needs_input" => theme.amber(),
        "error" => theme.red(),
        "paused" | "archived" => theme.faint(),
        _ => theme.accent(),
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

fn is_experience_live(exp: &Value) -> bool {
    exp.pointer("/serving/live")
        .and_then(Value::as_bool)
        .or_else(|| exp.get("served").and_then(Value::as_bool))
        .unwrap_or(false)
}

fn workspace_status(state: &WorkspaceState, theme: &Theme) -> (&'static str, &'static str, Style) {
    if state.loading || state.busy {
        return ("◈", "Syncing", theme.accent());
    }
    if matches!(state.notice, Some((Tone::Error, _))) {
        return ("▪", "Attention", theme.red());
    }
    let listed = state.listed_experiences();
    if listed.iter().any(|e| {
        e.get("needs_input").and_then(Value::as_bool) == Some(true)
            || e.get("stage").and_then(Value::as_str) == Some("needs_input")
    }) {
        return ("▪", "Needs input", theme.amber());
    }
    if listed.iter().any(|e| {
        matches!(
            e.get("stage").and_then(Value::as_str),
            Some("setting_up" | "training" | "updating")
        )
    }) {
        return ("◈", "Learning", theme.accent());
    }
    if listed.iter().any(|e| is_experience_live(e)) {
        return ("▪", "Live", theme.green());
    }
    if !listed.is_empty()
        && listed.iter().all(|e| {
            matches!(
                e.get("stage").and_then(Value::as_str),
                Some("paused" | "archived")
            )
        })
    {
        return ("○", "Paused", theme.faint());
    }
    ("○", "Ready", theme.faint())
}

fn latest_activity_entry(state: &WorkspaceState) -> Option<(String, String, String)> {
    state
        .listed_experiences()
        .into_iter()
        .filter_map(|exp| {
            let raw_ts = exp.get("updated_at").and_then(Value::as_str)?;
            let parsed = OffsetDateTime::parse(raw_ts, &Rfc3339).ok();
            let name = cell(exp.get("name"), &cell(exp.get("experience_id"), ""));
            let summary = cell(exp.get("summary"), "");
            if name.is_empty() && summary.is_empty() {
                return None;
            }
            Some((parsed, raw_ts, name, summary))
        })
        .max_by(|a, b| match (a.0, b.0) {
            (Some(ta), Some(tb)) => ta.cmp(&tb),
            _ => a.1.cmp(b.1),
        })
        .map(|(_, raw_ts, name, summary)| (short_time(raw_ts), name, summary))
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

pub fn draw(
    frame: &mut Frame,
    state: &WorkspaceState,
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
    let composer_h = match &state.mode {
        WorkspaceMode::Browse => 0,
        _ => 3,
    };
    let is_empty = !state.loading && state.projects.is_empty() && state.experiences.is_empty();
    let overview_h: u16 = if is_empty || state.loading {
        0
    } else if pad.height >= 20 && pad.width >= 96 {
        6
    } else if pad.height >= 20 {
        5
    } else if pad.height >= 16 {
        4
    } else {
        1
    };
    let rule_h: u16 = u16::from(pad.height >= 14);
    let [header, top_rule, overview, main, composer, notice_area, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(rule_h),
        Constraint::Length(overview_h),
        Constraint::Min(8),
        Constraint::Length(composer_h),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(pad);

    let (glyph, status_word, status_style) = workspace_status(state, theme);
    let header_left = Line::from(vec![
        Span::styled("▪ ", theme.accent()),
        Span::styled("SPINE", theme.bold()),
        Span::styled(format!(" v{}", env!("CARGO_PKG_VERSION")), theme.dim()),
        Span::styled("  │  ", theme.border()),
        Span::styled("WORKSPACE", theme.faint()),
    ]);
    let mut right_spans = Vec::new();
    if let Some(banner) = update_banner {
        if header.width >= 60 {
            right_spans.push(Span::styled(
                format!("{}  ·  ", banner.tui_badge()),
                theme.dim(),
            ));
        }
    }
    if state.loading || state.busy {
        right_spans.extend(theme.status_chip(spinner, "syncing", theme.accent()));
    } else {
        right_spans.extend(theme.status_chip(glyph, status_word, status_style));
    }
    let header_right = Line::from(right_spans).right_aligned();
    frame.render_widget(Paragraph::new(header_left), header);
    frame.render_widget(Paragraph::new(header_right), header);

    if rule_h > 0 {
        frame.render_widget(
            Paragraph::new(Line::styled(
                "─".repeat(top_rule.width as usize),
                theme.border(),
            )),
            top_rule,
        );
    }

    if overview_h > 0 {
        draw_overview(frame, state, overview, theme);
    }

    let has_error = matches!(state.notice, Some((Tone::Error, _)));
    if is_empty && has_error && main.height >= 8 {
        draw_centered_empty_state(
            frame,
            main,
            theme.red(),
            "Unable to load workspace",
            "Check your connection and press r to retry.",
            None,
            theme,
        );
    } else if is_empty && main.width >= 44 && main.height >= 8 {
        let hint = Line::from(vec![
            Span::styled("Press ", theme.dim()),
            Span::styled("/", theme.bold()),
            Span::styled(
                " and run project create, or connect your agent with ",
                theme.dim(),
            ),
            Span::styled("spine mcp", theme.ink()),
        ])
        .centered();
        draw_centered_empty_state(
            frame,
            main,
            theme.faint(),
            "CEREBELLAR · SPINE",
            "No projects yet. Create a project to start an always-on experience.",
            Some(hint),
            theme,
        );
    } else if state.loading && state.projects.is_empty() && main.height >= 8 {
        draw_centered_empty_state(
            frame,
            main,
            theme.accent(),
            "CEREBELLAR · SPINE",
            &format!("{spinner} Syncing your workspace…"),
            None,
            theme,
        );
    } else if main.width >= 72 {
        let left_pct = if main.width >= 100 { 39 } else { 36 };
        let [left, right] = Layout::horizontal([
            Constraint::Percentage(left_pct),
            Constraint::Percentage(100 - left_pct),
        ])
        .areas(main);
        let [proj_area, exp_area] =
            Layout::vertical([Constraint::Percentage(42), Constraint::Percentage(58)]).areas(left);
        draw_projects(frame, state, proj_area, theme);
        draw_experiences(frame, state, exp_area, theme);
        draw_detail(frame, state, right, theme, spinner);
    } else {
        let [top, bottom] =
            Layout::vertical([Constraint::Percentage(42), Constraint::Percentage(58)]).areas(main);
        draw_experiences(frame, state, top, theme);
        draw_detail(frame, state, bottom, theme, spinner);
    }

    if composer_h > 0 {
        draw_composer(frame, state, composer, theme);
    }
    draw_notice(frame, state, notice_area, theme);
    draw_footer(frame, state, footer, theme);
}

fn format_exp_relative(exp: &Value) -> Option<String> {
    let raw = exp
        .get("updated_at")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;
    let rel = format_relative_time(raw);
    if rel.is_empty() {
        None
    } else {
        Some(rel)
    }
}

/// Something is being set up, trained or changed.
fn is_learning(exp: &Value) -> bool {
    matches!(
        exp.get("stage").and_then(Value::as_str),
        Some("setting_up" | "training" | "updating")
    )
}

fn needs_input(exp: &Value) -> bool {
    exp.get("needs_input").and_then(Value::as_bool) == Some(true)
        || exp.get("stage").and_then(Value::as_str) == Some("needs_input")
}

/// The workspace in figures, each with what it stands for, and the latest change under them.
/// A short window keeps the figures only, and the shortest one line of counts.
fn draw_overview(frame: &mut Frame, state: &WorkspaceState, area: Rect, theme: &Theme) {
    let listed = state.listed_experiences();
    let names = |holds: &dyn Fn(&Value) -> bool| -> Vec<String> {
        listed
            .iter()
            .filter(|e| holds(e))
            .map(|e| cell(e.get("name"), &cell(e.get("experience_id"), "")))
            .collect()
    };
    let live = names(&is_experience_live);
    let learning = names(&is_learning);
    let waiting = names(&needs_input);

    if area.height < 4 {
        let mut counts = vec![
            Span::styled(
                format!(" {}", plural(state.projects.len(), "project", "projects")),
                theme.bold(),
            ),
            Span::styled("  │  ", theme.border()),
            Span::styled(
                plural(listed.len(), "experience", "experiences"),
                theme.bold(),
            ),
        ];
        for (standing, count, word) in [
            (Standing::Live, live.len(), "live"),
            (Standing::Learning, learning.len(), "learning"),
            (Standing::NeedsInput, waiting.len(), "needs input"),
        ] {
            if count > 0 {
                counts.push(Span::styled("  │  ", theme.border()));
                counts.push(Span::styled(
                    format!("{} {count} {word}", standing.glyph()),
                    standing.style(theme),
                ));
            }
        }
        frame.render_widget(Paragraph::new(Line::from(counts)), area);
        return;
    }

    let held = |project: &Value| -> bool {
        let id = project.get("project_id").or_else(|| project.get("id"));
        id.is_some()
            && listed
                .iter()
                .any(|e| is_experience_live(e) && e.get("project_id") == id)
    };
    let with_live = state.projects.iter().filter(|p| held(p)).count();
    let others: Vec<(Standing, usize)> = board::counts(listed.iter().copied())
        .into_iter()
        .filter(|(standing, _)| {
            !matches!(
                standing,
                Standing::Live | Standing::Learning | Standing::NeedsInput
            )
        })
        .collect();
    let or = |names: &[String], none: &str| -> String {
        if names.is_empty() {
            none.to_string()
        } else {
            names.join(", ")
        }
    };
    let tone = |count: usize, some: Style| if count > 0 { some } else { theme.dim() };

    let mut figures = vec![
        Figure::new("Projects", state.projects.len().to_string(), theme.ink())
            .note(if with_live > 0 {
                format!("{with_live} serving")
            } else {
                "None serving yet".to_string()
            })
            .rank(3),
        Figure::new("Experiences", listed.len().to_string(), theme.ink())
            .note(if others.is_empty() {
                "Across every project".to_string()
            } else {
                board::in_words(&others)
            })
            .rank(2),
        Figure::new(
            "Live",
            live.len().to_string(),
            tone(live.len(), theme.green()),
        )
        .note(or(&live, "None yet")),
        Figure::new(
            "Learning",
            learning.len().to_string(),
            tone(learning.len(), theme.accent()),
        )
        .note(or(&learning, "Nothing under way")),
        if waiting.is_empty() {
            Figure::new("Needs input", "0", theme.dim()).note("Nothing waits")
        } else {
            Figure::new(
                "Needs input",
                format!("{} {}", Standing::NeedsInput.glyph(), waiting.len()),
                theme.amber(),
            )
            .note(waiting.join(", "))
            .alert(true)
        },
    ];
    if let Some(usage) = &state.token_usage {
        figures.push(
            Figure::new(
                "Tokens today",
                format_tokens_compact(usage.totals.today_tokens),
                theme.ink(),
            )
            .note(format!(
                "7 days {}",
                format_tokens_compact(usage.totals.week_tokens)
            ))
            .days(usage.daily.iter().map(|d| d.total_tokens).collect())
            .rank(1),
        );
    }

    let with_latest = area.height >= 5;
    let [cards, latest] = Layout::vertical([
        Constraint::Length(area.height - u16::from(with_latest)),
        Constraint::Length(u16::from(with_latest)),
    ])
    .areas(area);
    board::draw(frame, &figures, cards, theme);
    if !with_latest {
        return;
    }
    let line = match latest_activity_entry(state) {
        Some((when, name, summary)) => {
            let prefix = format!(" LATEST  {when}  ");
            let room = (latest.width as usize).saturating_sub(width(&prefix) + 1);
            let name = clip(&name, room);
            let rest = room.saturating_sub(width(&name) + 2);
            let mut spans = vec![
                Span::styled(" LATEST  ", theme.dim()),
                Span::styled(format!("{when}  "), theme.faint()),
                Span::styled(name.clone(), theme.ink()),
            ];
            if !summary.is_empty() && rest > 8 {
                let gap = if name.is_empty() { "" } else { "  " };
                spans.push(Span::styled(
                    format!("{gap}{}", clip(&summary, rest)),
                    theme.faint(),
                ));
            }
            Line::from(spans)
        }
        None => Line::styled(" LATEST  No recent updates yet.", theme.dim()),
    };
    frame.render_widget(Paragraph::new(line), latest);
}

fn draw_centered_empty_state(
    frame: &mut Frame,
    area: Rect,
    mark_style: ratatui::style::Style,
    heading: &str,
    caption: &str,
    hint: Option<Line<'static>>,
    theme: &Theme,
) {
    let hint_h = if hint.is_some() { 2 } else { 0 };
    let total_h = 4 + hint_h;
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
    y += 1;
    frame.render_widget(
        Paragraph::new(Line::styled(caption.to_string(), theme.faint()).centered()),
        Rect {
            x: area.x,
            y,
            width: area.width,
            height: 1,
        },
    );
    if let Some(hint) = hint {
        frame.render_widget(
            Paragraph::new(hint),
            Rect {
                x: area.x,
                y: y + 2,
                width: area.width,
                height: 1,
            },
        );
    }
}

/// How a list is laid out in its panel: cards of two rows while they all fit, with a blank
/// row between them where there is room, and else single rows around the chosen one.
struct Cards {
    tall: bool,
    gap: bool,
    from: usize,
    to: usize,
}

impl Cards {
    fn of(chosen: usize, count: usize, room: usize) -> Self {
        let tall = count * 2 <= room;
        let (from, to) = board::window(chosen, count, if tall { count } else { room });
        Self {
            tall,
            gap: tall && (count * 3).saturating_sub(1) <= room,
            from,
            to,
        }
    }

    /// `3–12 of 40`, when some rows are out of sight.
    fn hidden(&self, count: usize, theme: &Theme) -> Option<Line<'static>> {
        (self.to - self.from < count).then(|| {
            Line::styled(
                format!(" {}–{} of {count} ", self.from + 1, self.to),
                theme.dim(),
            )
            .right_aligned()
        })
    }
}

/// The ground of a row and the mark before it; the mark shows the choice without colour too.
fn choice(selected: bool, theme: &Theme) -> (Style, Span<'static>) {
    if selected {
        (
            Style::new().bg(theme.selected),
            Span::styled("▌ ", theme.accent()),
        )
    } else {
        (Style::new(), Span::raw("  "))
    }
}

fn draw_projects(frame: &mut Frame, state: &WorkspaceState, area: Rect, theme: &Theme) {
    let focused = state.focus == Focus::Projects && state.mode == WorkspaceMode::Browse;
    let block = board::panel("Projects", focused, theme);
    let inner = block.inner(area);

    if state.projects.is_empty() {
        frame.render_widget(block, area);
        let text = if state.loading {
            "Loading projects…"
        } else {
            "No projects yet. Press / and run project create."
        };
        frame.render_widget(
            Paragraph::new(Line::styled(text, theme.dim())).wrap(Wrap { trim: true }),
            inner,
        );
        return;
    }

    let total = state.projects.len();
    let cards = Cards::of(state.selected_project, total, inner.height as usize);
    let block = match cards.hidden(total, theme) {
        Some(range) => block.title_top(range),
        None => block,
    };
    frame.render_widget(block, area);

    let room = inner.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    for (at, proj) in state
        .projects
        .iter()
        .enumerate()
        .take(cards.to)
        .skip(cards.from)
    {
        let (ground, mark) = choice(at == state.selected_project, theme);
        let name_style = if at == state.selected_project {
            theme.bold()
        } else {
            theme.ink()
        };
        let count = proj.get("experience_count").and_then(Value::as_u64);
        lines.push(board::between(
            vec![
                mark.clone(),
                Span::styled(cell(proj.get("name"), "Untitled"), name_style),
            ],
            count
                .map(|n| vec![Span::styled(format!("{n} "), theme.faint())])
                .unwrap_or_default(),
            room,
            ground,
        ));
        if !cards.tall {
            continue;
        }
        let id = proj.get("project_id").or_else(|| proj.get("id"));
        let stands = board::counts(
            state
                .experiences
                .iter()
                .filter(|e| id.is_some() && e.get("project_id") == id),
        );
        let known: usize = stands.iter().map(|(_, n)| n).sum();
        // The bar is for the whole project or not at all.
        let under = if count.is_some_and(|n| n != known as u64) {
            Vec::new()
        } else if known == 0 {
            vec![Span::styled("No experiences yet", theme.dim())]
        } else {
            board::mix(&stands, room.saturating_sub(3), theme)
        };
        let mut left = vec![mark];
        left.extend(under);
        lines.push(board::between(left, Vec::new(), room, ground));
        if cards.gap {
            lines.push(Line::raw(""));
        }
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

/// `━━━━━━━──── 83%`
fn progress_spans(percent: u64, bar: usize, style: Style, theme: &Theme) -> Vec<Span<'static>> {
    let percent = percent.min(100) as usize;
    let filled = percent * bar / 100;
    vec![
        Span::styled("━".repeat(filled), style),
        Span::styled("─".repeat(bar - filled), theme.track()),
        Span::styled(format!(" {percent}%"), theme.ink()),
    ]
}

fn draw_experiences(frame: &mut Frame, state: &WorkspaceState, area: Rect, theme: &Theme) {
    let focused = state.focus == Focus::Experiences && state.mode == WorkspaceMode::Browse;
    let block = board::panel("Experiences", focused, theme);
    let inner = block.inner(area);

    let visible = state.visible_experiences();
    if visible.is_empty() {
        frame.render_widget(block, area);
        let text = if state.loading {
            "Loading experiences…".to_string()
        } else {
            format!("{PROJECT_EMPTY_PHRASE} Press / to run experience create.")
        };
        frame.render_widget(
            Paragraph::new(Line::styled(text, theme.dim())).wrap(Wrap { trim: true }),
            inner,
        );
        return;
    }

    let cards = Cards::of(
        state.selected_experience,
        visible.len(),
        inner.height as usize,
    );
    let block = match cards.hidden(visible.len(), theme) {
        Some(range) => block.title_top(range),
        None => block,
    };
    frame.render_widget(block, area);

    let room = inner.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    for (at, exp) in visible.iter().enumerate().take(cards.to).skip(cards.from) {
        let selected = at == state.selected_experience;
        let (ground, mark) = choice(selected, theme);
        let stage = cell(exp.get("stage"), "setting_up");
        let standing = Standing::of(exp);
        let status = if standing == Standing::Live {
            "Live"
        } else {
            stage_label(&stage)
        };
        let updated = format_exp_relative(exp);
        let title = cell(exp.get("name"), &cell(exp.get("experience_id"), ""));
        let title_w = width(&title);
        let mut name = vec![
            mark.clone(),
            Span::styled(format!("{} ", standing.glyph()), standing.style(theme)),
            Span::styled(title, if selected { theme.bold() } else { theme.ink() }),
        ];
        if let Some(code) = crate::opaque::clean_code_name(exp.get("code_name")) {
            if cards.tall && title_w + width(&code) + width(status) + 10 <= room {
                name.push(Span::styled(format!("  {code}"), theme.faint()));
            }
        }
        if !cards.tall {
            let mut right = vec![Span::styled(status, standing.style(theme))];
            if let Some(when) = updated {
                right.push(Span::styled(format!(" · {when}"), theme.dim()));
            }
            right.push(Span::raw(" "));
            lines.push(board::between(name, right, room, ground));
            continue;
        }
        lines.push(board::between(
            name,
            vec![Span::styled(format!("{status} "), standing.style(theme))],
            room,
            ground,
        ));
        let mut under = vec![mark, Span::raw("  ")];
        match exp.get("progress_percent").and_then(Value::as_u64) {
            Some(percent) if standing == Standing::Learning => {
                under.extend(progress_spans(
                    percent,
                    (room / 3).clamp(6, 16),
                    standing.style(theme),
                    theme,
                ));
            }
            _ => {
                let summary = cell(exp.get("summary"), "");
                under.push(Span::styled(
                    if summary.is_empty() {
                        default_summary_for_stage(&stage).to_string()
                    } else {
                        summary
                    },
                    theme.dim(),
                ));
            }
        }
        lines.push(board::between(
            under,
            updated
                .map(|when| vec![Span::styled(format!("{when} "), theme.dim())])
                .unwrap_or_default(),
            room,
            ground,
        ));
        if cards.gap {
            lines.push(Line::raw(""));
        }
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_detail(
    frame: &mut Frame,
    state: &WorkspaceState,
    area: Rect,
    theme: &Theme,
    spinner: &str,
) {
    let block = board::panel("Experience", false, theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(exp) = state.active_detail() else {
        let text = if state.loading {
            "Loading…"
        } else {
            "Select an experience to inspect its status, updates, and live answers."
        };
        frame.render_widget(
            Paragraph::new(Line::styled(text, theme.dim())).wrap(Wrap { trim: true }),
            inner,
        );
        return;
    };

    let mut lines: Vec<Line<'static>> = Vec::new();
    let name = cell(exp.get("name"), "Experience");
    let id = cell(exp.get("experience_id").or_else(|| exp.get("id")), "");
    let stage = cell(exp.get("stage"), "setting_up");
    let active = matches!(stage.as_str(), "setting_up" | "training" | "updating");
    let pill = stage_style(&stage, theme);
    let training_opt = TrainingMetrics::from_experience(exp);

    lines.push(Line::styled(name, theme.bold()));
    if let Some(code) = crate::opaque::clean_code_name(exp.get("code_name")) {
        lines.push(Line::styled(code, theme.faint()));
    }
    if let Some(model) =
        crate::opaque::clean_model_code_name(exp.pointer("/serving/model_code_name"))
    {
        let live = exp.pointer("/serving/live").and_then(Value::as_bool) == Some(true);
        lines.push(Line::from(vec![
            Span::styled(if live { "live model " } else { "model " }, theme.dim()),
            Span::styled(model, theme.faint()),
        ]));
    }
    let updated = match (
        format_exp_relative(exp),
        exp.get("updated_at").and_then(Value::as_str),
    ) {
        (Some(when), _) if !id.is_empty() => format!("{id} · Updated {when}"),
        (Some(when), Some(at)) => format!("Updated {when} · {}", format_short_utc(at)),
        _ => id.clone(),
    };
    lines.push(Line::styled(updated, theme.dim()));
    let mut status_spans = theme.status_chip(
        if active { spinner } else { "▪" },
        stage_label(&stage),
        pill,
    );
    let is_live = is_experience_live(exp);
    if training_opt
        .as_ref()
        .is_some_and(TrainingMetrics::is_superhuman)
    {
        status_spans.push(Span::raw(" "));
        status_spans.extend(theme.status_chip("◆", "above current", theme.green()));
    }
    if is_live {
        status_spans.push(Span::raw(" "));
        status_spans.extend(theme.status_chip("▪", "Serving live", theme.green()));
    }
    lines.push(Line::from(status_spans));

    if inner.width >= 38 {
        lines.push(stage_rail_line(
            &stage,
            exp.get("progress_percent").and_then(Value::as_u64),
            is_live,
            inner.width as usize,
            spinner,
            theme,
            false,
        ));
    }

    if let Some(pct) = exp.get("progress_percent").and_then(Value::as_u64) {
        let bar = (inner.width as usize).saturating_sub(6).max(10);
        lines.push(Line::from(progress_spans(pct, bar, pill, theme)));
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
            Span::styled("Improvement: ", theme.faint()),
            Span::styled(headline.to_string(), theme.green()),
        ]));
    }

    if let Some(training) = training_opt {
        lines.push(Line::raw(""));
        lines.push(board::heading("Learning", inner.width as usize, theme));
        let mut figures = Vec::new();
        let of = |done: u64, all: Option<u64>| match all {
            Some(all) => format!("{done}/{all}"),
            None => done.to_string(),
        };
        if let Some(round) = training.round {
            figures
                .push(Figure::new("Round", of(round, training.total_rounds), theme.ink()).rank(2));
        }
        if let Some(step) = training.step {
            figures.push(Figure::new("Step", of(step, training.total_steps), theme.ink()).rank(1));
        }
        if let Some(ms) = exp
            .pointer("/serving/latency_ms")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && *n >= 0.0)
        {
            if is_live {
                figures.push(Figure::new("Answers in", fmt_latency_ms(ms), theme.green()).rank(3));
            }
        }
        if let Some(left) = training.eta_seconds.filter(|left| active && *left > 0.0) {
            figures.push(Figure::new("Left", fmt_duration_compact(left), theme.ink()).rank(4));
        }
        lines.extend(board::strip(&figures, inner.width as usize, theme));

        let mut stat_parts = Vec::new();
        if let Some(a) = training.actors {
            stat_parts.push(format!("Streams {}", fmt_compact_count(a)));
        }
        if let Some(r) = training.rollouts.or(training.episodes) {
            stat_parts.push(format!("Trials {}", fmt_compact_count(r)));
        }
        if let Some(s) = training.simulations {
            stat_parts.push(format!("Answers {}", fmt_compact_count(s)));
        }
        if let Some(rate) = training.episodes_per_sec.filter(|r| *r > 0.0) {
            stat_parts.push(format!("{} trials/s", fmt_rate(rate)));
        }
        if !stat_parts.is_empty() {
            lines.push(Line::styled(
                format!("  {}", stat_parts.join(" · ")),
                theme.faint(),
            ));
        }

        if let Some(best) = training.best.as_ref().filter(|b| b.score.is_some()) {
            let score = best.score.unwrap_or(0.0);
            let mut text = format!("best {}", fmt_score(score));
            if let Some(diff) = best.difference {
                text.push_str(&format!(" ({} vs current)", fmt_signed(diff)));
            }
            if let Some(at) = best.step.or(best.round) {
                text.push_str(&format!(" @ {at}"));
            }
            lines.push(Line::from(vec![
                Span::styled("  ◆ ", theme.green()),
                Span::styled(text, theme.green()),
            ]));
        }

        // Compact Braille learning-curve sparkline right inside the workspace pane.
        if training.has_plottable_points() && inner.height >= 18 && inner.width >= 34 {
            let spark_cols = (inner.width as usize).saturating_sub(2).clamp(16, 54);
            let spark_rows = if inner.height >= 25 {
                4
            } else if inner.height >= 21 {
                3
            } else {
                2
            };
            let spark = mini_braille_lines(&training, spark_cols, spark_rows, theme);
            for sline in spark {
                let sp: Vec<Span<'static>> = sline
                    .spans
                    .into_iter()
                    .map(|span| {
                        let preserved = span.content.replace(' ', "\u{2800}");
                        Span::styled(preserved, span.style)
                    })
                    .collect();
                lines.push(Line::from(sp));
            }
        }

        if let Some(first_learned) = training.learned.first() {
            lines.push(Line::from(vec![
                Span::styled("  ▪ ", theme.accent()),
                Span::styled(first_learned.clone(), theme.ink()),
            ]));
        }
        lines.push(Line::from(vec![
            Span::styled("  w / Enter ", theme.bold()),
            Span::styled("watch live dashboard", theme.dim()),
        ]));
    } else if active {
        lines.push(Line::from(vec![
            Span::styled("w / Enter ", theme.bold()),
            Span::styled("watch live dashboard", theme.dim()),
        ]));
    }

    if let Some(questions) = exp
        .get("questions")
        .and_then(Value::as_array)
        .filter(|q| !q.is_empty())
    {
        lines.push(Line::raw(""));
        lines.push(Line::styled(
            "Needs your input (press u to answer):",
            theme.amber().add_modifier(Modifier::BOLD),
        ));
        for (i, q) in questions.iter().enumerate() {
            let text = q
                .get("question")
                .and_then(Value::as_str)
                .or_else(|| q.as_str())
                .unwrap_or("");
            if !text.is_empty() {
                lines.push(Line::from(vec![
                    Span::styled(format!("  {}. ", i + 1), theme.amber()),
                    Span::styled(text.to_string(), theme.ink()),
                ]));
            }
        }
    }

    if let Some(decision) = &state.last_decision {
        lines.push(Line::raw(""));
        lines.push(Line::styled("Last test answer:", theme.faint()));
        let action = serde_json::to_string(decision.get("action").unwrap_or(&json!(null)))
            .unwrap_or_default();
        let mut dec_spans = vec![Span::styled(format!("  action: {action}"), theme.green())];
        if let Some(conf) = decision.get("confidence").and_then(Value::as_f64) {
            dec_spans.push(Span::styled(
                format!("  ({:.0}%)", conf * 100.0),
                theme.dim(),
            ));
        }
        lines.push(Line::from(dec_spans));
    }

    lines.push(Line::raw(""));
    lines.push(board::heading(
        "Recent updates",
        inner.width as usize,
        theme,
    ));
    if !state.updates.is_empty() {
        for item in state.updates.iter().take(6) {
            let when = short_time(&cell(item.get("created_at"), ""));
            let kind = cell(item.get("kind"), "update").to_ascii_uppercase();
            let msg = cell(item.get("message"), "");
            if !msg.is_empty() {
                lines.push(Line::from(vec![
                    Span::styled(format!("  {when} "), theme.dim()),
                    Span::styled(format!("[{kind}] "), theme.accent()),
                    Span::styled(msg, theme.ink()),
                ]));
            }
        }
    } else if let Some(activity) = exp
        .get("recent_activity")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        for item in activity.iter().take(6) {
            let when = short_time(&cell(item.get("at"), ""));
            let summary = cell(item.get("text"), "");
            if !summary.is_empty() {
                lines.push(Line::from(vec![
                    Span::styled(format!("  {when} "), theme.dim()),
                    Span::styled(summary, theme.ink()),
                ]));
            }
        }
    } else {
        lines.push(Line::styled("  No updates yet.", theme.dim()));
    }

    // A short panel gives its empty rows to what it has to say.
    if inner.height < 16 {
        lines.retain(|line| line.width() > 0);
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
}

fn draw_composer(frame: &mut Frame, state: &WorkspaceState, area: Rect, theme: &Theme) {
    let (title, input) = match &state.mode {
        WorkspaceMode::ComposeUpdate(input) => {
            let is_answer = state
                .active_detail()
                .and_then(|d| d.get("stage"))
                .and_then(Value::as_str)
                == Some("needs_input");
            (
                if is_answer {
                    " Answer clarifying question (Enter to send, Esc to cancel) "
                } else {
                    " Send update (Enter to send, Esc to cancel) "
                },
                input,
            )
        }
        WorkspaceMode::ComposeDecide(input) => (
            " Test decide JSON state (Enter to send, Esc to cancel) ",
            input,
        ),
        WorkspaceMode::Browse => return,
    };
    let block = Block::bordered()
        .border_type(BorderType::Plain)
        .border_style(theme.accent())
        .title_top(theme.eyebrow(title.trim(), true));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let content = Line::from(vec![
        Span::styled("❯ ", theme.bold()),
        Span::styled(input.text.clone(), theme.ink()),
    ]);
    frame.render_widget(Paragraph::new(content), inner);
    let x = inner.x + 2 + input.cursor as u16;
    frame.set_cursor_position((x.min(inner.right().saturating_sub(1)), inner.y));
}

fn draw_notice(frame: &mut Frame, state: &WorkspaceState, area: Rect, theme: &Theme) {
    if let Some((tone, text)) = &state.notice {
        let style = match tone {
            Tone::Error => theme.red(),
            Tone::Done => theme.green(),
            Tone::Note => theme.faint(),
            Tone::Out => theme.ink(),
        };
        frame.render_widget(Paragraph::new(Line::styled(text.clone(), style)), area);
    }
}

fn draw_footer(frame: &mut Frame, state: &WorkspaceState, area: Rect, theme: &Theme) {
    let pairs: &[(&str, &str)] = match &state.mode {
        WorkspaceMode::Browse => &[
            ("Pane", "Tab"),
            ("Select", "↑/↓"),
            ("Watch", "w"),
            ("Usage", "g"),
            ("Update", "u"),
            ("Decide", "t"),
            ("Pause", "p"),
            ("Refresh", "r"),
            ("Commands", "/"),
            ("Quit", "Ctrl+Q"),
        ],
        WorkspaceMode::ComposeUpdate(_) | WorkspaceMode::ComposeDecide(_) => {
            &[("Send", "Enter"), ("Cancel", "Esc"), ("Quit", "Ctrl+Q")]
        }
    };
    let line = board::keys(
        pairs,
        &["Refresh", "Decide", "Pause", "Update", "Usage", "Pane"],
        area.width as usize,
        theme,
    );
    frame.render_widget(Paragraph::new(line), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::KeyEventState;
    use ratatui::Terminal;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: ratatui::crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    fn render(state: &WorkspaceState, cols: u16, rows: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(cols, rows)).unwrap();
        terminal
            .draw(|frame| draw(frame, state, &Theme::indexed(), "⠋", None))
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
    fn renders_master_detail_and_inline_composers_without_leaks() {
        let mut ws = WorkspaceState::new();
        let first = ws.apply_loaded(
            vec![json!({
                "project_id": "proj-1",
                "slug": "logistics",
                "name": "Logistics",
                "summary": "Fleet ops",
                "experience_count": 1,
                "github_repo": "secret/repo"
            })],
            vec![json!({
                "experience_id": "exp-1",
                "project_id": "proj-1",
                "name": "Delivery routing",
                "stage": "needs_input",
                "summary": "Waiting on shift cutoff time."
            })],
        );
        assert_eq!(first.as_deref(), Some("exp-1"));
        ws.apply_experience_loaded(
            "exp-1",
            json!({
                "experience_id": "exp-1",
                "project_id": "proj-1",
                "name": "Delivery routing",
                "code_name": "M-v13-moonwalk-exp-midi-tr-3fa9c2",
                "serving": {"live": false, "status": "off", "model_code_name": "M-v13-moonwalk-mod-midi-tr-8b01de"},
                "stage": "needs_input",
                "summary": "Waiting on shift cutoff time.",
                "questions": [{"id": "q1", "question": "Cutoff time in UTC?"}],
                "experience_runtime": "hidden_internal"
            }),
            vec![json!({
                "update_id": "upd-1",
                "seq": 1,
                "kind": "brief",
                "message": "Optimize city routes.",
                "created_at": "2026-12-18T09:00:00Z"
            })],
        );

        let text = render(&ws, 110, 32);
        assert!(text.contains("Logistics"), "{text}");
        assert!(text.contains("Delivery routing"), "{text}");
        assert!(text.contains("M-v13-moonwalk-exp-midi-tr-3fa9c2"), "{text}");
        assert!(
            text.contains("model M-v13-moonwalk-mod-midi-tr-8b01de"),
            "{text}"
        );
        assert!(text.contains("NEEDS INPUT"), "{text}");
        assert!(text.contains("Cutoff time in UTC?"), "{text}");
        assert!(text.contains("Optimize city routes."), "{text}");
        assert!(!text.contains("secret/repo"), "{text}");
        assert!(!text.contains("hidden_internal"), "{text}");

        // Press 'u' to compose an answer update.
        assert_eq!(
            ws.handle_key(press(KeyCode::Char('u'))),
            WorkspaceAction::None
        );
        for c in "18:00 UTC".chars() {
            ws.handle_key(press(KeyCode::Char(c)));
        }
        let action = ws.handle_key(press(KeyCode::Enter));
        assert_eq!(
            action,
            WorkspaceAction::SendUpdate {
                experience_id: "exp-1".into(),
                message: "18:00 UTC".into(),
                kind: "answer".into(),
            }
        );

        // Press 't' to open decide tester and submit `{}`.
        assert_eq!(
            ws.handle_key(press(KeyCode::Char('t'))),
            WorkspaceAction::None
        );
        let action = ws.handle_key(press(KeyCode::Enter));
        assert_eq!(
            action,
            WorkspaceAction::TestDecide {
                experience_id: "exp-1".into(),
                state: json!({}),
            }
        );
    }

    #[test]
    fn workspace_overview_shows_counts_live_names_latest_and_training_summary() {
        let mut ws = WorkspaceState::new();
        ws.apply_loaded_with_usage(
            vec![
                json!({"project_id": "p1", "slug": "math", "name": "Math", "experience_count": 2}),
                json!({"project_id": "p2", "slug": "ops", "name": "Ops", "experience_count": 1}),
            ],
            vec![
                json!({
                    "experience_id": "e1", "project_id": "p1", "name": "Lean4 Proof Search",
                    "stage": "ready", "served": true, "summary": "Serving live.",
                    "updated_at": "2026-12-18T10:00:00Z"
                }),
                json!({
                    "experience_id": "e2", "project_id": "p1", "name": "Order Routing",
                    "stage": "training", "served": true, "summary": "Round 4 improving.",
                    "updated_at": "2026-12-18T11:30:00Z"
                }),
                json!({
                    "experience_id": "e3", "project_id": "p2", "name": "Inventory",
                    "stage": "paused", "served": false, "summary": "Paused by user.",
                    "updated_at": "2026-12-17T09:00:00Z"
                }),
            ],
            Some(TokenUsageReport::from_value(&json!({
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
                "daily": [],
                "by_experience": []
            }))),
        );
        ws.apply_experience_loaded(
            "e1",
            json!({
                "experience_id": "e1",
                "project_id": "p1",
                "name": "Lean4 Proof Search",
                "stage": "training",
                "summary": "Training in progress.",
                "updated_at": "2026-12-18T11:30:00Z",
                "serving": {"live": true, "status": "live"},
                "training": {
                    "round": 4, "total_rounds": 8, "step": 36, "total_steps": 64,
                    "actors": 64, "rollouts": 12480, "simulations": 54000,
                    "episodes_per_sec": 252.0,
                    "best": {"step": 36, "score": -844.0, "difference": 68.0},
                    "learned": ["Decomposing algebraic goals improved closure rate."]
                }
            }),
            vec![],
        );

        let text = render(&ws, 120, 32);
        for want in [
            "PROJECTS",
            "EXPERIENCES",
            "LIVE",
            "LEARNING",
            "NEEDS INPUT",
            "TOKENS TODAY",
            "84.2k",
            "7 days 412.9k",
            "LATEST",
            "Lean4 Proof Search",
            "Order Routing",
            "Updated",
            "[ LEARNING ]",
            "ROUND",
            "4/8",
            "STEP",
            "36/64",
            "Streams 64",
            "Trials 12.5k",
            "Answers 54.0k",
            "best -844.0 (+68.0 vs current) @ 36",
            "Decomposing algebraic goals improved closure rate.",
            "watch live dashboard",
        ] {
            assert!(text.contains(want), "missing {want:?}:\n{text}");
        }

        // 'w' opens watch from Projects focus; Enter switches to Experiences then opens watch.
        assert_eq!(ws.focus, Focus::Projects);
        assert_eq!(
            ws.handle_key(press(KeyCode::Char('w'))),
            WorkspaceAction::WatchExperience("e1".into())
        );
        assert_eq!(ws.handle_key(press(KeyCode::Enter)), WorkspaceAction::None);
        assert_eq!(ws.focus, Focus::Experiences);
        assert_eq!(
            ws.handle_key(press(KeyCode::Enter)),
            WorkspaceAction::WatchExperience("e1".into())
        );
    }

    #[test]
    fn overview_excludes_orphaned_experiences_not_in_listed_projects() {
        let mut ws = WorkspaceState::new();
        ws.apply_loaded(
            vec![
                json!({"project_id": "p1", "slug": "math", "name": "Math", "experience_count": 1}),
            ],
            vec![
                json!({
                    "experience_id": "e1", "project_id": "p1", "name": "Listed Exp",
                    "stage": "ready", "served": false, "summary": "Ready."
                }),
                json!({
                    "experience_id": "e2", "project_id": "orphan", "name": "Orphan GPU Test",
                    "stage": "ready", "served": true, "summary": "Serving live."
                }),
                json!({
                    "experience_id": "e3", "name": "Missing Project",
                    "stage": "idle", "served": false, "summary": "Idle."
                }),
            ],
        );
        let text = render(&ws, 110, 28);
        let figures = text
            .lines()
            .skip_while(|line| !line.contains("NEEDS INPUT"))
            .nth(1)
            .unwrap();
        let values: Vec<&str> = figures.split('│').map(str::trim).collect();
        // Projects, experiences, live, learning, needs input.
        assert_eq!(values, ["", "1", "1", "0", "0", "0", ""], "{text}");
        assert!(!text.contains("Orphan GPU Test"), "{text}");
        // The shortest window says the same in one line.
        let short = render(&ws, 110, 14);
        assert!(short.contains("1 project  │  1 experience"), "{short}");
        assert!(!short.contains("3 experiences"), "{short}");
    }

    /// `count` experiences of one project, the first one learning.
    fn many(count: usize) -> WorkspaceState {
        let mut ws = WorkspaceState::new();
        ws.apply_loaded(
            vec![json!({"project_id": "p1", "name": "Fleet", "experience_count": count})],
            (0..count)
                .map(|at| {
                    json!({
                        "experience_id": format!("e{at}"), "project_id": "p1",
                        "name": format!("Route {at:02}"),
                        "stage": if at == 0 { "training" } else { "ready" },
                        "progress_percent": if at == 0 { json!(46) } else { json!(null) },
                        "summary": "Model ready.",
                    })
                })
                .collect(),
        );
        ws
    }

    #[test]
    fn projects_show_what_they_hold_and_experiences_how_far_they_are() {
        let text = render(&many(3), 120, 34);
        for want in ["1 learning, 2 ready", "━", "46%", "Model ready."] {
            assert!(text.contains(want), "missing {want:?}:\n{text}");
        }
        // A project whose experiences were not all read shows no bar for a part of them.
        let mut part = many(3);
        part.projects[0]["experience_count"] = json!(9);
        assert!(!render(&part, 120, 34).contains("1 learning, 2 ready"));
    }

    #[test]
    fn the_chosen_experience_of_a_long_list_stays_in_sight() {
        let mut ws = many(40);
        ws.focus = Focus::Experiences;
        for chosen in [0, 7, 21, 39] {
            ws.selected_experience = chosen;
            let text = render(&ws, 120, 34);
            assert!(text.contains(&format!("Route {chosen:02}")), "{text}");
            assert!(text.contains("of 40"), "{text}");
        }
    }

    #[test]
    fn what_waits_for_the_person_is_named_in_the_figures() {
        let mut ws = many(2);
        ws.experiences[1]["stage"] = json!("needs_input");
        let text = render(&ws, 120, 34);
        assert!(text.contains("◇ 1"), "{text}");
        assert!(text.contains("Route 01"), "{text}");
    }

    #[test]
    fn every_window_size_draws_without_a_panic() {
        for (cols, rows) in [(20, 8), (40, 12), (60, 16), (72, 20), (80, 24), (220, 60)] {
            let text = render(&many(5), cols, rows);
            assert_eq!(text.lines().count(), usize::from(rows));
        }
    }

    #[test]
    fn the_empty_workspace_heading_fits_the_narrowest_window_that_shows_it() {
        let empty = WorkspaceState::new();
        for (cols, rows) in [(44, 24), (80, 24), (220, 60)] {
            let text = render(&empty, cols, rows);
            assert!(
                text.contains("CEREBELLAR · SPINE"),
                "{cols}x{rows}:\n{text}"
            );
        }
    }

    #[test]
    fn header_renders_subtle_update_badge() {
        let mut ws = WorkspaceState::new();
        ws.loading = false;
        let backend = TestBackend::new(100, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let banner = UpdateBanner::Installed("0.10.1".into());
        terminal
            .draw(|frame| draw(frame, &ws, &Theme::indexed(), "⠋", Some(&banner)))
            .unwrap();
        let buf = terminal.backend().buffer();
        let mut text = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                text.push_str(buf[(x, y)].symbol());
            }
            text.push('\n');
        }
        assert!(text.contains("v0.10.1 ready on restart"), "{text}");
    }
}
