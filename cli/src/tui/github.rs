//! Interactive full-screen GitHub Code Host & Repository manager for the Spine TUI (`/github`).
//!
//! Models connection status, active GitHub organization switching, searchable multi-repo
//! selection with live chips, GitHub sync/refresh, and non-blocking OAuth connect polling.

use std::collections::HashSet;
use std::time::Instant;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};
use ratatui::Frame;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::app::{Input, Tone};
use super::theme::Theme;
use crate::commands::github::{
    visibility_label, GitHubInstallation, GitHubRepository, GitHubStatus, ReposList,
    SelectionResult, BOT_LOGIN,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GithubMode {
    Browse,
    Search,
    PickOrg { cursor: usize },
    ConfirmDisconnect,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectFlow {
    pub job: u64,
    pub install_url: Option<String>,
    pub opened: bool,
    pub started: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GithubAction {
    None,
    Close,
    Quit,
    StartConnect,
    CancelConnect(u64),
    SwitchOrg(u64),
    SyncRepos(Option<u64>),
    SaveSelection {
        installation_id: u64,
        repo_ids: Vec<u64>,
    },
    OpenManage(String),
    Disconnect(u64),
}

#[derive(Debug, Clone, PartialEq)]
pub struct GithubState {
    pub status: Option<GitHubStatus>,
    pub repos: Vec<GitHubRepository>,
    pub manage_url: Option<String>,
    pub mode: GithubMode,
    pub search: Input,
    pub cursor: usize,
    pub loading: bool,
    pub syncing: bool,
    pub saving: bool,
    pub connecting: Option<ConnectFlow>,
    pub notice: Option<(Tone, String)>,
}

impl GithubState {
    pub fn new() -> Self {
        Self {
            status: None,
            repos: Vec::new(),
            manage_url: None,
            mode: GithubMode::Browse,
            search: Input::default(),
            cursor: 0,
            loading: true,
            syncing: false,
            saving: false,
            connecting: None,
            notice: None,
        }
    }

    pub fn active_installation(&self) -> Option<&GitHubInstallation> {
        self.status
            .as_ref()
            .and_then(GitHubStatus::active_installation)
    }

    pub fn filtered_indices(&self) -> Vec<usize> {
        let needle = self.search.text.trim().to_ascii_lowercase();
        self.repos
            .iter()
            .enumerate()
            .filter(|(_, repo)| {
                needle.is_empty()
                    || repo.full_name.to_ascii_lowercase().contains(&needle)
                    || repo.name.to_ascii_lowercase().contains(&needle)
            })
            .map(|(index, _)| index)
            .collect()
    }

    pub fn selected_repos(&self) -> Vec<&GitHubRepository> {
        self.repos.iter().filter(|r| r.is_selected).collect()
    }

    pub fn apply_loaded(
        &mut self,
        status: GitHubStatus,
        repos: Option<ReposList>,
        notice: Option<(Tone, String)>,
    ) {
        self.loading = false;
        self.syncing = false;
        self.saving = false;
        self.manage_url = repos
            .as_ref()
            .map(|list| list.manage_url.clone())
            .or_else(|| {
                status
                    .active_installation()
                    .map(|inst| inst.manage_url.clone())
            });
        self.repos = repos.map(|list| list.repos).unwrap_or_default();
        self.status = Some(status);
        self.clamp_cursor();
        if let Some(note) = notice {
            self.notice = Some(note);
        }
    }

    pub fn apply_error(&mut self, message: String) {
        self.loading = false;
        self.syncing = false;
        self.saving = false;
        self.notice = Some((Tone::Error, message));
    }

    pub fn apply_connect_started(&mut self, job: u64, install_url: String, opened: bool) {
        if let Some(flow) = &mut self.connecting {
            if flow.job == job {
                flow.install_url = Some(install_url.clone());
                flow.opened = opened;
                let msg = if opened {
                    "Opened GitHub in your browser. Complete installation to finish."
                } else {
                    "Open the GitHub install URL shown above to finish connecting."
                };
                self.notice = Some((Tone::Note, msg.into()));
            }
        }
    }

    pub fn apply_connect_finished(
        &mut self,
        job: u64,
        result: Result<(GitHubStatus, Option<ReposList>, String), String>,
    ) {
        if self.connecting.as_ref().is_some_and(|flow| flow.job == job) {
            self.connecting = None;
        }
        match result {
            Ok((status, repos, message)) => {
                self.apply_loaded(status, repos, Some((Tone::Done, message)));
            }
            Err(error) => {
                self.apply_error(error);
            }
        }
    }

    pub fn apply_selection_saved(&mut self, result: Result<SelectionResult, String>) {
        self.saving = false;
        match result {
            Ok(saved) => {
                let selected_ids: HashSet<u64> = saved.selected_repo_ids.iter().copied().collect();
                for repo in &mut self.repos {
                    if repo.installation_id == saved.installation.installation_id {
                        repo.is_selected = selected_ids.contains(&repo.repo_id);
                    }
                }
                if let Some(status) = &mut self.status {
                    for inst in &mut status.installations {
                        if inst.installation_id == saved.installation.installation_id {
                            *inst = saved.installation.clone();
                        }
                    }
                    if status.active_installation_id == Some(saved.installation.installation_id) {
                        status.selected_repo_count = saved.selected_count;
                        status.selected_repos = saved.selected_repos.clone();
                    }
                }
                self.notice = Some((
                    Tone::Done,
                    format!(
                        "Saved {} selected repo(s) for {}.",
                        saved.selected_count, saved.installation.account_login
                    ),
                ));
            }
            Err(error) => {
                self.notice = Some((Tone::Error, format!("Could not save selection: {error}")));
            }
        }
    }

    pub fn paste(&mut self, text: &str) {
        if self.mode == GithubMode::Search {
            self.search.insert_str(text);
            self.cursor = 0;
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> GithubAction {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('q') {
            return GithubAction::Quit;
        }
        if ctrl && key.code == KeyCode::Char('c') {
            if let Some(flow) = self.connecting.take() {
                self.notice = Some((Tone::Note, "Cancelled GitHub connection poll.".into()));
                return GithubAction::CancelConnect(flow.job);
            }
            return GithubAction::Close;
        }

        match self.mode.clone() {
            GithubMode::Search => self.handle_search_key(key, ctrl),
            GithubMode::PickOrg { cursor } => self.handle_pick_org_key(cursor, key),
            GithubMode::ConfirmDisconnect => self.handle_disconnect_key(key),
            GithubMode::Browse => self.handle_browse_key(key),
        }
    }

    fn handle_search_key(&mut self, key: KeyEvent, ctrl: bool) -> GithubAction {
        match key.code {
            KeyCode::Esc | KeyCode::Enter => {
                self.mode = GithubMode::Browse;
                self.clamp_cursor();
            }
            KeyCode::Char('u') if ctrl => {
                self.search.clear();
                self.cursor = 0;
            }
            KeyCode::Char('w') if ctrl => {
                self.search.delete_word();
                self.cursor = 0;
            }
            KeyCode::Char('a') if ctrl => self.search.home(),
            KeyCode::Char('e') if ctrl => self.search.end(),
            KeyCode::Left => self.search.left(),
            KeyCode::Right => self.search.right(),
            KeyCode::Home => self.search.home(),
            KeyCode::End => self.search.end(),
            KeyCode::Backspace => {
                self.search.backspace();
                self.cursor = 0;
            }
            KeyCode::Delete => {
                self.search.delete();
                self.cursor = 0;
            }
            KeyCode::Char(c) if !ctrl => {
                self.search.insert(c);
                self.cursor = 0;
            }
            _ => {}
        }
        GithubAction::None
    }

    fn handle_pick_org_key(&mut self, mut cursor: usize, key: KeyEvent) -> GithubAction {
        let org_count = self
            .status
            .as_ref()
            .map_or(0, |status| status.installations.len());
        // Last item is always "+ Install to another organization".
        let total = org_count + 1;
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.mode = GithubMode::Browse;
                GithubAction::None
            }
            KeyCode::Up | KeyCode::Char('k') => {
                cursor = cursor.checked_sub(1).unwrap_or(total - 1);
                self.mode = GithubMode::PickOrg { cursor };
                GithubAction::None
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                cursor = (cursor + 1) % total;
                self.mode = GithubMode::PickOrg { cursor };
                GithubAction::None
            }
            KeyCode::Enter => {
                self.mode = GithubMode::Browse;
                if cursor < org_count {
                    let target = self
                        .status
                        .as_ref()
                        .and_then(|s| s.installations.get(cursor))
                        .map(|inst| {
                            (
                                inst.installation_id,
                                inst.is_active,
                                inst.account_login.clone(),
                            )
                        });
                    if let Some((id, is_active, login)) = target {
                        if is_active {
                            self.notice = Some((
                                Tone::Note,
                                format!("Already using GitHub organization {login}."),
                            ));
                            return GithubAction::None;
                        }
                        self.loading = true;
                        self.search.clear();
                        self.cursor = 0;
                        self.notice = Some((Tone::Note, format!("Switching to {login}…")));
                        return GithubAction::SwitchOrg(id);
                    }
                } else {
                    return GithubAction::StartConnect;
                }
                GithubAction::None
            }
            _ => GithubAction::None,
        }
    }

    fn handle_disconnect_key(&mut self, key: KeyEvent) -> GithubAction {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                self.mode = GithubMode::Browse;
                if let Some(active) = self.active_installation() {
                    let id = active.installation_id;
                    let login = active.account_login.clone();
                    self.loading = true;
                    self.notice = Some((Tone::Note, format!("Disconnecting {login}…")));
                    return GithubAction::Disconnect(id);
                }
                GithubAction::None
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Char('q') => {
                self.mode = GithubMode::Browse;
                self.notice = Some((Tone::Note, "Nothing was disconnected.".into()));
                GithubAction::None
            }
            _ => GithubAction::None,
        }
    }

    fn handle_browse_key(&mut self, key: KeyEvent) -> GithubAction {
        let filtered = self.filtered_indices();
        match key.code {
            KeyCode::Char('q') => GithubAction::Close,
            KeyCode::Esc => {
                if let Some(flow) = self.connecting.take() {
                    self.notice = Some((Tone::Note, "Cancelled GitHub connection poll.".into()));
                    return GithubAction::CancelConnect(flow.job);
                }
                if !self.search.is_empty() {
                    self.search.clear();
                    self.cursor = 0;
                    return GithubAction::None;
                }
                GithubAction::Close
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if !filtered.is_empty() {
                    self.cursor = self.cursor.checked_sub(1).unwrap_or(filtered.len() - 1);
                }
                GithubAction::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if !filtered.is_empty() {
                    self.cursor = (self.cursor + 1) % filtered.len();
                }
                GithubAction::None
            }
            KeyCode::Char(' ') | KeyCode::Enter => {
                let Some(&repo_index) = filtered.get(self.cursor) else {
                    return GithubAction::None;
                };
                let Some(active_id) = self.active_installation().map(|i| i.installation_id) else {
                    return GithubAction::None;
                };
                if let Some(repo) = self.repos.get_mut(repo_index) {
                    repo.is_selected = !repo.is_selected;
                }
                let repo_ids: Vec<u64> = self
                    .repos
                    .iter()
                    .filter(|r| r.is_selected)
                    .map(|r| r.repo_id)
                    .collect();
                self.saving = true;
                GithubAction::SaveSelection {
                    installation_id: active_id,
                    repo_ids,
                }
            }
            KeyCode::Char('/') => {
                if self.active_installation().is_some() {
                    self.mode = GithubMode::Search;
                }
                GithubAction::None
            }
            KeyCode::Char('r') => {
                if let Some(active) = self.active_installation() {
                    let id = active.installation_id;
                    self.syncing = true;
                    self.notice = Some((Tone::Note, "Syncing repositories from GitHub…".into()));
                    GithubAction::SyncRepos(Some(id))
                } else {
                    GithubAction::None
                }
            }
            KeyCode::Char('o') => {
                if let Some(status) = &self.status {
                    if !status.installations.is_empty() {
                        let initial = status
                            .installations
                            .iter()
                            .position(|inst| inst.is_active)
                            .unwrap_or(0);
                        self.mode = GithubMode::PickOrg { cursor: initial };
                    } else {
                        return GithubAction::StartConnect;
                    }
                }
                GithubAction::None
            }
            KeyCode::Char('c') => {
                if self.connecting.is_some() {
                    self.notice = Some((
                        Tone::Note,
                        "Already waiting for GitHub authorization. Press Esc to cancel.".into(),
                    ));
                    return GithubAction::None;
                }
                if self.status.as_ref().is_some_and(|s| !s.configured) {
                    self.notice = Some((
                        Tone::Error,
                        "GitHub integration is not configured on this server.".into(),
                    ));
                    return GithubAction::None;
                }
                GithubAction::StartConnect
            }
            KeyCode::Char('m') => {
                if let Some(url) = self.manage_url.clone() {
                    GithubAction::OpenManage(url)
                } else {
                    GithubAction::None
                }
            }
            KeyCode::Char('x') => {
                let Some(active_id) = self.active_installation().map(|i| i.installation_id) else {
                    return GithubAction::None;
                };
                if !self.repos.iter().any(|r| r.is_selected) {
                    self.notice = Some((Tone::Note, "No repositories are selected.".into()));
                    return GithubAction::None;
                }
                for repo in &mut self.repos {
                    repo.is_selected = false;
                }
                self.saving = true;
                GithubAction::SaveSelection {
                    installation_id: active_id,
                    repo_ids: Vec::new(),
                }
            }
            KeyCode::Char('d') => {
                if self.active_installation().is_some() {
                    self.mode = GithubMode::ConfirmDisconnect;
                }
                GithubAction::None
            }
            _ => GithubAction::None,
        }
    }

    fn clamp_cursor(&mut self) {
        let count = self.filtered_indices().len();
        if count == 0 {
            self.cursor = 0;
        } else if self.cursor >= count {
            self.cursor = count - 1;
        }
    }
}

pub fn draw(frame: &mut Frame, state: &GithubState, theme: &Theme, spinner: &str) {
    let area = frame.area();
    let pad = Rect {
        x: area.x + 1,
        y: area.y,
        width: area.width.saturating_sub(2),
        height: area.height,
    };

    let connect_height = if state.connecting.is_some() { 4 } else { 0 };
    let notice_height = if state.notice.is_some() { 1 } else { 0 };
    let [header_area, connect_area, org_area, repos_area, notice_area, footer_area] =
        Layout::vertical([
            Constraint::Length(3),
            Constraint::Length(connect_height),
            Constraint::Length(6),
            Constraint::Min(6),
            Constraint::Length(notice_height),
            Constraint::Length(1),
        ])
        .areas(pad);

    draw_header(frame, state, header_area, theme, spinner);
    if connect_height > 0 {
        draw_connect_banner(frame, state, connect_area, theme, spinner);
    }
    draw_org_and_search(frame, state, org_area, theme, spinner);
    draw_repo_list(frame, state, repos_area, theme, spinner);
    if let Some((tone, text)) = &state.notice {
        let style = match tone {
            Tone::Done => theme.green(),
            Tone::Error => theme.red(),
            Tone::Note => theme.faint(),
            Tone::Out => theme.ink(),
        };
        let prefix = match tone {
            Tone::Done => "✓ ",
            Tone::Error => "✗ ",
            _ => "● ",
        };
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(prefix, style),
                Span::styled(
                    clip(text, notice_area.width.saturating_sub(3) as usize),
                    style,
                ),
            ])),
            notice_area,
        );
    }
    draw_footer(frame, state, footer_area, theme);

    match &state.mode {
        GithubMode::PickOrg { cursor } => draw_org_picker(frame, state, *cursor, area, theme),
        GithubMode::ConfirmDisconnect => draw_disconnect_confirm(frame, state, area, theme),
        _ => {}
    }
}

fn draw_header(frame: &mut Frame, state: &GithubState, area: Rect, theme: &Theme, spinner: &str) {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.border());
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let (badge_dot, badge_text, badge_style) = match &state.status {
        None => (spinner, "Loading…", theme.accent()),
        Some(st) if !st.configured => ("○", "Not configured", theme.dim()),
        Some(st) if st.connected => ("●", "Connected", theme.green()),
        Some(_) => ("○", "Not connected", theme.amber()),
    };
    let bot = state
        .status
        .as_ref()
        .map(|s| s.bot_login.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(BOT_LOGIN);

    let left = Line::from(vec![
        Span::styled(" GitHub ", theme.bold()),
        Span::styled("· Code Host  ", theme.faint()),
        Span::styled(format!("{badge_dot} {badge_text}"), badge_style),
        Span::styled(format!("  · {bot}"), theme.dim()),
    ]);

    let right = if let Some(active) = state.active_installation() {
        let org_count = state.status.as_ref().map_or(1, |s| s.installations.len());
        let suffix = if org_count > 1 {
            format!(" ({org_count} orgs)")
        } else {
            String::new()
        };
        Line::from(vec![
            Span::styled(
                format!("@{} ", active.account_login),
                theme.accent().add_modifier(Modifier::BOLD),
            ),
            Span::styled(suffix, theme.dim()),
        ])
        .right_aligned()
    } else {
        Line::styled("No org connected ", theme.dim()).right_aligned()
    };

    frame.render_widget(Paragraph::new(left), inner);
    frame.render_widget(Paragraph::new(right), inner);
}

fn draw_connect_banner(
    frame: &mut Frame,
    state: &GithubState,
    area: Rect,
    theme: &Theme,
    spinner: &str,
) {
    let Some(flow) = &state.connecting else {
        return;
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.accent())
        .title(Line::styled(
            " Connecting GitHub ",
            theme.accent().add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let elapsed = flow.started.elapsed().as_secs();
    let head = Line::from(vec![
        Span::styled(format!(" {spinner} "), theme.accent()),
        Span::styled(
            if flow.opened {
                format!("Waiting for GitHub authorization in browser ({elapsed}s) · Esc to cancel")
            } else {
                format!("Waiting for GitHub authorization ({elapsed}s) · Open the link below · Esc to cancel")
            },
            theme.ink(),
        ),
    ]);
    let url_line = match &flow.install_url {
        Some(url) => Line::styled(
            format!(" {}", clip(url, inner.width.saturating_sub(2) as usize)),
            theme.accent(),
        ),
        None => Line::styled(" Requesting install URL from Spine…", theme.dim()),
    };
    frame.render_widget(Paragraph::new(vec![head, url_line]), inner);
}

fn draw_org_and_search(
    frame: &mut Frame,
    state: &GithubState,
    area: Rect,
    theme: &Theme,
    spinner: &str,
) {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(if state.mode == GithubMode::Search {
            theme.accent()
        } else {
            theme.border()
        })
        .title(Line::styled(
            " Organization & Selected Repositories ",
            theme.faint(),
        ));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(active) = state.active_installation() else {
        let msg = if state.loading {
            format!(" {spinner} Loading GitHub status…")
        } else if state.status.as_ref().is_some_and(|s| !s.configured) {
            " GitHub App credentials are not configured on this Mythein API server.".into()
        } else {
            " Press [c] to connect a GitHub organization and grant repository access.".into()
        };
        frame.render_widget(
            Paragraph::new(vec![Line::raw(""), Line::styled(msg, theme.faint())]),
            inner,
        );
        return;
    };

    let selected = state.selected_repos();
    let total = state.repos.len();
    let sync_status = if state.syncing {
        format!("{spinner} syncing…")
    } else if state.saving {
        format!("{spinner} saving…")
    } else {
        format!("{} selected / {} accessible", selected.len(), total)
    };

    let org_line = Line::from(vec![
        Span::styled(format!(" {} ", active.account_login), theme.bold()),
        Span::styled(format!("({})", active.account_type), theme.dim()),
        Span::styled("  ·  ", theme.dim()),
        Span::styled(
            sync_status,
            if state.syncing || state.saving {
                theme.accent()
            } else {
                theme.faint()
            },
        ),
    ]);

    // Selected repository chips (mirroring reference UI).
    let mut chip_spans = vec![Span::styled(" Selected: ", theme.dim())];
    if selected.is_empty() {
        chip_spans.push(Span::styled(
            "none (press Space on any repo below)",
            theme.dim(),
        ));
    } else {
        let mut used = 11usize;
        let max_w = inner.width.saturating_sub(2) as usize;
        for (shown, repo) in selected.iter().enumerate() {
            let chip = format!(" [✓ {}] ", repo.name);
            let w = UnicodeWidthStr::width(chip.as_str());
            if used + w + 8 > max_w && shown > 0 {
                let remaining = selected.len() - shown;
                chip_spans.push(Span::styled(format!(" +{remaining} more"), theme.dim()));
                break;
            }
            chip_spans.push(Span::styled(chip, theme.green()));
            used += w;
        }
    }

    // Search bar line.
    let search_active = state.mode == GithubMode::Search;
    let search_line = if search_active {
        Line::from(vec![
            Span::styled(" / ", theme.accent().add_modifier(Modifier::BOLD)),
            Span::styled(state.search.text.clone(), theme.ink()),
            Span::styled("▎", theme.accent()),
        ])
    } else if !state.search.is_empty() {
        Line::from(vec![
            Span::styled(" / ", theme.accent()),
            Span::styled(state.search.text.clone(), theme.ink()),
            Span::styled("  (Esc clears filter)", theme.dim()),
        ])
    } else {
        Line::from(vec![
            Span::styled(" / ", theme.dim()),
            Span::styled(
                "Search repos… (press / to filter, r to sync from GitHub)",
                theme.dim(),
            ),
        ])
    };

    frame.render_widget(
        Paragraph::new(vec![
            org_line,
            Line::from(chip_spans),
            Line::raw(""),
            search_line,
        ]),
        inner,
    );
}

fn draw_repo_list(
    frame: &mut Frame,
    state: &GithubState,
    area: Rect,
    theme: &Theme,
    spinner: &str,
) {
    let filtered = state.filtered_indices();
    let title = if state.active_installation().is_some() {
        format!(" Repositories ({}) ", filtered.len())
    } else {
        " Repositories ".into()
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.border())
        .title(Line::styled(title, theme.faint()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if state.loading && state.repos.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(format!(" {spinner} "), theme.accent()),
                Span::styled("Loading repositories…", theme.faint()),
            ])),
            inner,
        );
        return;
    }

    if state.active_installation().is_none() {
        frame.render_widget(
            Paragraph::new(vec![
                Line::raw(""),
                Line::styled(
                    "Connect your GitHub organization to pick repositories shared across",
                    theme.faint(),
                )
                .centered(),
                Line::styled("Mythein Console, Spine CLI, and Spine TUI.", theme.faint())
                    .centered(),
                Line::raw(""),
                Line::from(vec![
                    Span::styled("Press ", theme.dim()),
                    Span::styled(" c ", theme.accent().add_modifier(Modifier::BOLD)),
                    Span::styled(" to install & connect the Mythein GitHub App", theme.ink()),
                ])
                .centered(),
            ]),
            inner,
        );
        return;
    }

    if filtered.is_empty() {
        let empty = if !state.search.is_empty() {
            "No repositories match your filter. Press Esc to clear."
        } else {
            "No accessible repositories in this installation. Press [m] to grant access on GitHub or [r] to sync."
        };
        frame.render_widget(
            Paragraph::new(vec![
                Line::raw(""),
                Line::styled(empty, theme.faint()).centered(),
            ])
            .wrap(Wrap { trim: true }),
            inner,
        );
        return;
    }

    let visible = inner.height as usize;
    let offset = if state.cursor >= visible {
        state.cursor + 1 - visible
    } else {
        0
    };
    let width = inner.width as usize;

    for (row_offset, &repo_idx) in filtered.iter().enumerate().skip(offset).take(visible) {
        let repo = &state.repos[repo_idx];
        let chosen = row_offset == state.cursor;
        let y = inner.y + (row_offset - offset) as u16;
        let row_rect = Rect {
            x: inner.x,
            y,
            width: inner.width,
            height: 1,
        };
        let bg = if chosen {
            Style::new().bg(theme.selected)
        } else {
            Style::new()
        };
        let check = if repo.is_selected {
            Span::styled(" [✓] ", theme.green().add_modifier(Modifier::BOLD))
        } else {
            Span::styled(" [ ] ", theme.dim())
        };
        let meta = format!("{} · {} ", visibility_label(repo), repo.default_branch);
        let meta_w = UnicodeWidthStr::width(meta.as_str());
        let name_room = width.saturating_sub(7 + meta_w);
        let name_text = clip(&repo.full_name, name_room);
        let name_w = UnicodeWidthStr::width(name_text.as_str());
        let gap = width.saturating_sub(5 + name_w + meta_w);
        let name_style = if repo.is_selected {
            theme.bold()
        } else if chosen {
            theme.ink()
        } else {
            theme.faint()
        };
        let line = Line::from(vec![
            check,
            Span::styled(name_text, name_style),
            Span::raw(" ".repeat(gap)),
            Span::styled(meta, theme.dim()),
        ]);
        frame.render_widget(Paragraph::new(line).style(bg), row_rect);
    }
}

fn draw_footer(frame: &mut Frame, state: &GithubState, area: Rect, theme: &Theme) {
    let pairs: &[(&str, &str)] = match state.mode {
        GithubMode::Search => &[("Done", "Enter/Esc"), ("Clear", "Ctrl+U")],
        GithubMode::PickOrg { .. } => &[("Select", "↑/↓"), ("Use", "Enter"), ("Cancel", "Esc")],
        GithubMode::ConfirmDisconnect => &[("Confirm", "y"), ("Cancel", "n/Esc")],
        GithubMode::Browse => &[
            ("Move", "↑/↓"),
            ("Toggle", "Space"),
            ("Search", "/"),
            ("Sync", "r"),
            ("Org", "o"),
            ("Connect", "c"),
            ("Manage", "m"),
            ("Clear", "x"),
            ("Disconnect", "d"),
            ("Back", "q"),
        ],
    };
    let mut spans = Vec::new();
    for (idx, (label, key)) in pairs.iter().enumerate() {
        if idx > 0 {
            spans.push(Span::styled(" | ", theme.dim()));
        }
        spans.push(Span::styled(*label, theme.ink()));
        spans.push(Span::raw(" "));
        spans.push(Span::styled(*key, theme.dim()));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_org_picker(
    frame: &mut Frame,
    state: &GithubState,
    cursor: usize,
    area: Rect,
    theme: &Theme,
) {
    let installations = state
        .status
        .as_ref()
        .map(|s| s.installations.as_slice())
        .unwrap_or(&[]);
    let rows = (installations.len() + 1).min(12) as u16;
    let popup_w = 64u16.min(area.width.saturating_sub(4));
    let popup_h = (rows + 4).min(area.height.saturating_sub(2));
    let popup = Rect {
        x: area.x + (area.width.saturating_sub(popup_w)) / 2,
        y: area.y + (area.height.saturating_sub(popup_h)) / 2,
        width: popup_w,
        height: popup_h,
    };
    frame.render_widget(Clear, popup);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.accent())
        .title(Line::styled(" Switch GitHub Organization ", theme.bold()));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let mut lines = Vec::new();
    for (idx, inst) in installations.iter().enumerate() {
        let chosen = idx == cursor;
        let marker = if chosen { "▶ " } else { "  " };
        let active_tag = if inst.is_active { " [active]" } else { "" };
        let label = format!(
            "{marker}{} ({} · {}/{} selected){active_tag}",
            inst.account_login, inst.account_type, inst.selected_repo_count, inst.repo_count
        );
        let style = if chosen {
            theme.bold().bg(theme.selected)
        } else if inst.is_active {
            theme.green()
        } else {
            theme.ink()
        };
        lines.push(Line::styled(clip(&label, inner.width as usize), style));
    }
    let add_idx = installations.len();
    let add_chosen = cursor == add_idx;
    let add_label = format!(
        "{}+ Install Mythein App to another organization",
        if add_chosen { "▶ " } else { "  " }
    );
    let add_style = if add_chosen {
        theme
            .accent()
            .add_modifier(Modifier::BOLD)
            .bg(theme.selected)
    } else {
        theme.accent()
    };
    lines.push(Line::raw(""));
    lines.push(Line::styled(
        clip(&add_label, inner.width as usize),
        add_style,
    ));
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_disconnect_confirm(frame: &mut Frame, state: &GithubState, area: Rect, theme: &Theme) {
    let login = state
        .active_installation()
        .map(|i| i.account_login.as_str())
        .unwrap_or("this organization");
    let popup_w = 56u16.min(area.width.saturating_sub(4));
    let popup_h = 6u16.min(area.height.saturating_sub(2));
    let popup = Rect {
        x: area.x + (area.width.saturating_sub(popup_w)) / 2,
        y: area.y + (area.height.saturating_sub(popup_h)) / 2,
        width: popup_w,
        height: popup_h,
    };
    frame.render_widget(Clear, popup);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.red())
        .title(Line::styled(
            " Disconnect GitHub ",
            theme.red().add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let lines = vec![
        Line::styled(format!("Disconnect '{login}' from Mythein?"), theme.bold()).centered(),
        Line::styled(
            "Selected repositories for this org will be cleared.",
            theme.faint(),
        )
        .centered(),
        Line::raw(""),
        Line::from(vec![
            Span::styled("Press ", theme.dim()),
            Span::styled("y", theme.red().add_modifier(Modifier::BOLD)),
            Span::styled(" to disconnect or ", theme.dim()),
            Span::styled("n", theme.ink()),
            Span::styled(" to keep it", theme.dim()),
        ])
        .centered(),
    ];
    frame.render_widget(Paragraph::new(lines), inner);
}

fn clip(text: &str, room: usize) -> String {
    if UnicodeWidthStr::width(text) <= room {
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

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::KeyEventState;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: ratatui::crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    fn seeded_state() -> GithubState {
        let mut st = GithubState::new();
        let inst1 = GitHubInstallation {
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
        let inst2 = GitHubInstallation {
            installation_id: 2002,
            account_id: 5002,
            account_login: "mythein".into(),
            account_type: "Organization".into(),
            account_avatar_url: None,
            manage_url: "https://github.com/organizations/mythein/settings/installations/2002"
                .into(),
            repository_selection: "all".into(),
            permissions: Default::default(),
            suspended_at: None,
            is_active: false,
            repo_count: 1,
            selected_repo_count: 0,
            created_at: "2026-12-17T09:00:00Z".into(),
            updated_at: "2026-12-17T09:00:00Z".into(),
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
        let status = GitHubStatus {
            configured: true,
            connected: true,
            app_slug: "mythein".into(),
            bot_login: BOT_LOGIN.into(),
            bot_id: 370_317_400,
            bot_email: "370317400+mythein[bot]@users.noreply.github.com".into(),
            coauthor_trailer: "".into(),
            install_url: "https://github.com/apps/mythein/installations/new".into(),
            installations: vec![inst1.clone(), inst2],
            active_installation_id: Some(1001),
            selected_repo_count: 1,
            selected_repos: vec![repos[0].clone()],
        };
        let list = ReposList {
            installation: inst1,
            manage_url: "https://github.com/organizations/warpdotdev/settings/installations/1001"
                .into(),
            repos,
            total_count: 2,
            selected_count: 1,
            synced_at: None,
        };
        st.apply_loaded(status, Some(list), None);
        st
    }

    #[test]
    fn search_toggle_and_org_picker_emit_expected_actions() {
        let mut st = seeded_state();

        // Filter to docs-internal and toggle it on -> SaveSelection([101, 102]).
        assert_eq!(st.handle_key(press(KeyCode::Char('/'))), GithubAction::None);
        for c in "internal".chars() {
            st.handle_key(press(KeyCode::Char(c)));
        }
        st.handle_key(press(KeyCode::Enter));
        assert_eq!(st.filtered_indices(), vec![1]);
        assert_eq!(
            st.handle_key(press(KeyCode::Char(' '))),
            GithubAction::SaveSelection {
                installation_id: 1001,
                repo_ids: vec![101, 102],
            }
        );

        // Open org picker, move down to mythein (index 1), press Enter -> SwitchOrg(2002).
        st.handle_key(press(KeyCode::Char('o')));
        st.handle_key(press(KeyCode::Down));
        assert_eq!(
            st.handle_key(press(KeyCode::Enter)),
            GithubAction::SwitchOrg(2002)
        );

        // Confirm disconnect flow.
        st.handle_key(press(KeyCode::Char('d')));
        assert_eq!(st.mode, GithubMode::ConfirmDisconnect);
        assert_eq!(
            st.handle_key(press(KeyCode::Char('y'))),
            GithubAction::Disconnect(1001)
        );
    }
}
