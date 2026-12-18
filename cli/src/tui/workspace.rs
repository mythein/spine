//! Interactive Always-On `Projects -> Experiences` master-detail workspace.
//!
//! Default TUI screen when signed in. Displays opaque plain-language status, clarifying
//! questions when `needs_input`, an update journal, and inline Update / Test Decide
//! composers without exposing internal RL metrics or engine fields.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Wrap};
use ratatui::Frame;
use serde_json::{json, Value};
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};

use super::app::{Input, Tone};
use super::mascot::{speech_bubble, Mascot, MascotSize, MascotState, PROJECT_EMPTY_PHRASE};
use super::theme::Theme;
use crate::opaque::{
    default_summary_for_stage, sanitize_experience_decision, sanitize_experience_status,
    sanitize_experience_summary, sanitize_experience_update_item, sanitize_project, stage_label,
};
use crate::output::cell;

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
    Reload,
    LoadExperience(String),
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

    pub fn apply_loaded(
        &mut self,
        projects: Vec<Value>,
        experiences: Vec<Value>,
    ) -> Option<String> {
        self.loading = false;
        self.projects = projects.iter().map(sanitize_project).collect();
        self.experiences = experiences
            .iter()
            .map(sanitize_experience_summary)
            .collect();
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
        self.notice = Some((Tone::Done, "Decision received.".into()));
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
                            self.notice = Some((Tone::Note, "Asking for a decision…".into()));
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

pub fn draw(
    frame: &mut Frame,
    state: &WorkspaceState,
    mascot: &Mascot,
    theme: &Theme,
    spinner: &str,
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
    let show_compact_mascot = !is_empty && !state.loading && pad.width >= 90 && pad.height >= 24;
    let header_h = if show_compact_mascot {
        MascotSize::Compact.height_u16()
    } else {
        1
    };
    let [header, main, composer, notice_area, footer] = Layout::vertical([
        Constraint::Length(header_h),
        Constraint::Min(8),
        Constraint::Length(composer_h),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(pad);

    if show_compact_mascot {
        let mw = MascotSize::Compact.width_u16();
        let [m_area, h_area] =
            Layout::horizontal([Constraint::Length(mw + 2), Constraint::Min(20)]).areas(header);
        frame.render_widget(
            Paragraph::new(mascot.render(MascotSize::Compact, theme)),
            Rect {
                x: m_area.x,
                y: m_area.y,
                width: mw,
                height: header_h,
            },
        );
        let status_word = match mascot.state {
            MascotState::Learning => ("Learning", theme.accent()),
            MascotState::Serving => ("Live", theme.green()),
            MascotState::NeedsInput => ("Needs input", theme.amber()),
            MascotState::Error => ("Attention", theme.amber()),
            MascotState::Paused => ("Paused", theme.faint()),
            MascotState::Creating => ("Working", theme.accent()),
            MascotState::Celebrate => ("Updated", theme.green()),
            MascotState::Loading => ("Syncing", theme.accent()),
            MascotState::AwakeIdle | MascotState::AwakeEmpty => ("Ready", theme.faint()),
        };
        let left_lines = vec![
            Line::raw(""),
            Line::from(vec![
                Span::styled("Spine ", theme.bold()),
                Span::styled(format!("v{} ", env!("CARGO_PKG_VERSION")), theme.dim()),
                Span::styled("· Workspace", theme.accent()),
            ]),
            Line::from(vec![
                Span::styled("● ", status_word.1),
                Span::styled(status_word.0, theme.faint()),
                Span::styled(
                    format!(
                        "  ·  {} project(s)  ·  {} experience(s)",
                        state.projects.len(),
                        state.experiences.len()
                    ),
                    theme.dim(),
                ),
            ]),
        ];
        frame.render_widget(Paragraph::new(left_lines), h_area);
    } else {
        let header_left = Line::from(vec![
            Span::styled("Spine ", theme.bold()),
            Span::styled("· Workspace", theme.accent()),
        ]);
        let header_right = if state.loading || state.busy {
            Line::from(vec![
                Span::styled(format!("{spinner} "), theme.accent()),
                Span::styled("Syncing…", theme.faint()),
            ])
            .right_aligned()
        } else {
            Line::styled(
                format!(
                    "{} project(s) · {} experience(s)",
                    state.projects.len(),
                    state.experiences.len()
                ),
                theme.dim(),
            )
            .right_aligned()
        };
        frame.render_widget(Paragraph::new(header_left), header);
        frame.render_widget(Paragraph::new(header_right), header);
    }

    let has_error = matches!(state.notice, Some((Tone::Error, _)));
    if is_empty && has_error && main.height >= 14 {
        draw_centered_mascot(
            frame,
            mascot,
            main,
            "Unable to load your workspace right now. Press r to retry.",
            theme,
        );
    } else if is_empty && main.width >= 60 && main.height >= 15 {
        draw_empty_home(frame, mascot, main, theme);
    } else if state.loading && state.projects.is_empty() && main.height >= 14 {
        draw_centered_mascot(frame, mascot, main, "Syncing your workspace…", theme);
    } else if main.width >= 72 {
        let [left, right] =
            Layout::horizontal([Constraint::Percentage(36), Constraint::Percentage(64)])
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

fn draw_centered_mascot(
    frame: &mut Frame,
    mascot: &Mascot,
    area: Rect,
    caption: &str,
    theme: &Theme,
) {
    let (mw, mh) = MascotSize::Hero.dims();
    let total_h = mh as u16 + 3;
    let y = area.y + area.height.saturating_sub(total_h) / 2;
    let mx = area.x + area.width.saturating_sub(mw as u16) / 2;
    frame.render_widget(
        Paragraph::new(mascot.render(MascotSize::Hero, theme)),
        Rect {
            x: mx,
            y,
            width: mw as u16,
            height: mh as u16,
        },
    );
    frame.render_widget(
        Paragraph::new(Line::styled(caption.to_string(), theme.faint()).centered()),
        Rect {
            x: area.x,
            y: y + mh as u16 + 1,
            width: area.width,
            height: 1,
        },
    );
}

fn draw_empty_home(frame: &mut Frame, mascot: &Mascot, area: Rect, theme: &Theme) {
    let (mw, mh) = MascotSize::Hero.dims();
    let bubble_max = (area.width as usize).saturating_sub(mw + 8).min(46);
    let bubble = speech_bubble(mascot.current_phrase(), bubble_max, theme);
    let bubble_w = bubble.iter().map(|l| l.width()).max().unwrap_or(0);
    let total_w = (mw + 2 + bubble_w) as u16;
    let total_h = mh as u16 + 4;
    let y = area.y + area.height.saturating_sub(total_h) / 2;
    let x = area.x + area.width.saturating_sub(total_w) / 2;

    frame.render_widget(
        Paragraph::new(mascot.render(MascotSize::Hero, theme)),
        Rect {
            x,
            y,
            width: mw as u16,
            height: mh as u16,
        },
    );
    let by = y + (mh as u16).saturating_sub(bubble.len() as u16) / 2;
    frame.render_widget(
        Paragraph::new(bubble),
        Rect {
            x: x + mw as u16 + 2,
            y: by,
            width: (bubble_w as u16).min(area.right().saturating_sub(x + mw as u16 + 2)),
            height: bubble_max.min(8) as u16,
        },
    );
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
    frame.render_widget(
        Paragraph::new(hint),
        Rect {
            x: area.x,
            y: y + mh as u16 + 2,
            width: area.width,
            height: 1,
        },
    );
}

fn draw_projects(frame: &mut Frame, state: &WorkspaceState, area: Rect, theme: &Theme) {
    let focused = state.focus == Focus::Projects && state.mode == WorkspaceMode::Browse;
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(if focused {
            theme.accent()
        } else {
            theme.border()
        })
        .title(Span::styled(
            " Projects ",
            if focused { theme.bold() } else { theme.faint() },
        ));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if state.projects.is_empty() {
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

    let lines: Vec<Line<'static>> = state
        .projects
        .iter()
        .enumerate()
        .map(|(i, proj)| {
            let selected = i == state.selected_project;
            let name = cell(proj.get("name"), "Untitled");
            let count = proj
                .get("experience_count")
                .and_then(Value::as_u64)
                .map(|n| format!(" ({n})"))
                .unwrap_or_default();
            let marker = if selected { "▶ " } else { "  " };
            let style = if selected {
                Style::new()
                    .fg(theme.ink)
                    .bg(theme.selected)
                    .add_modifier(Modifier::BOLD)
            } else {
                theme.ink()
            };
            Line::from(vec![
                Span::styled(marker, style),
                Span::styled(name, style),
                Span::styled(count, theme.dim()),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_experiences(frame: &mut Frame, state: &WorkspaceState, area: Rect, theme: &Theme) {
    let focused = state.focus == Focus::Experiences && state.mode == WorkspaceMode::Browse;
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(if focused {
            theme.accent()
        } else {
            theme.border()
        })
        .title(Span::styled(
            " Experiences ",
            if focused { theme.bold() } else { theme.faint() },
        ));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let visible = state.visible_experiences();
    if visible.is_empty() {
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

    let lines: Vec<Line<'static>> = visible
        .iter()
        .enumerate()
        .map(|(i, exp)| {
            let selected = i == state.selected_experience;
            let stage = cell(exp.get("stage"), "setting_up");
            let name = cell(exp.get("name"), &cell(exp.get("experience_id"), ""));
            let label = stage_label(&stage);
            let bg = if selected {
                Style::new().bg(theme.selected)
            } else {
                Style::new()
            };
            Line::from(vec![
                Span::styled(if selected { "▶ " } else { "  " }, bg.fg(theme.ink)),
                Span::styled("● ", stage_style(&stage, theme)),
                Span::styled(
                    name,
                    if selected {
                        theme.bold().bg(theme.selected)
                    } else {
                        theme.ink()
                    },
                ),
                Span::styled(format!("  {label}"), theme.dim()),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_detail(
    frame: &mut Frame,
    state: &WorkspaceState,
    area: Rect,
    theme: &Theme,
    spinner: &str,
) {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.border())
        .title(Span::styled(" Experience ", theme.faint()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(exp) = state.active_detail() else {
        let text = if state.loading {
            "Loading…"
        } else {
            "Select an experience to inspect its status, updates, and live decisions."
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

    lines.push(Line::from(vec![
        Span::styled(name, theme.bold()),
        Span::styled(format!("  {id}"), theme.dim()),
    ]));
    let mut status_spans = vec![
        Span::styled(
            if active {
                format!("{spinner} ")
            } else {
                "● ".into()
            },
            pill,
        ),
        Span::styled(
            stage_label(&stage).to_string(),
            pill.add_modifier(Modifier::BOLD),
        ),
    ];
    let is_live = exp
        .pointer("/serving/live")
        .and_then(Value::as_bool)
        .or_else(|| exp.get("served").and_then(Value::as_bool))
        .unwrap_or(false);
    if is_live {
        status_spans.push(Span::styled("   ● Serving live", theme.green()));
    }
    lines.push(Line::from(status_spans));

    if let Some(pct) = exp.get("progress_percent").and_then(Value::as_u64) {
        let pct = pct.min(100) as usize;
        let bar_w = (inner.width as usize).saturating_sub(10).clamp(10, 32);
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
            Span::styled("Improvement: ", theme.faint()),
            Span::styled(headline.to_string(), theme.green()),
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
        lines.push(Line::styled("Last test decision:", theme.faint()));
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
    lines.push(Line::styled("Recent updates:", theme.faint()));
    if !state.updates.is_empty() {
        for item in state.updates.iter().take(6) {
            let when = short_time(&cell(item.get("created_at"), ""));
            let kind = cell(item.get("kind"), "update");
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
        .border_type(BorderType::Rounded)
        .border_style(theme.accent())
        .title(Span::styled(title, theme.accent()));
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
            ("Update", "u"),
            ("Decide", "t"),
            ("Pause/Resume", "p"),
            ("Refresh", "r"),
            ("Commands", "/"),
            ("Quit", "Ctrl+Q"),
        ],
        WorkspaceMode::ComposeUpdate(_) | WorkspaceMode::ComposeDecide(_) => {
            &[("Send", "Enter"), ("Cancel", "Esc"), ("Quit", "Ctrl+Q")]
        }
    };
    let mut spans = Vec::new();
    for (i, (name, key)) in pairs.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(" | ", theme.dim()));
        }
        spans.push(Span::styled(*name, theme.ink()));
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
        let mascot = Mascot::new();
        terminal
            .draw(|frame| draw(frame, state, &mascot, &Theme::indexed(), "⠋"))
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
        assert!(text.contains("Needs input"), "{text}");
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
}
