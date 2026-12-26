//! The state of the screen and what each key does to it. Nothing here draws; `view` does.

use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::Value;

use super::jobs::{self, Handle, Msg, Profile, UsageMsg, WorkspaceMsg};
use super::lists::{self, Kind, Table};
use super::palette::{self, Action, Command, Page};
use super::usage::{UsageAction, UsageState};
use super::watch::{WatchAction, WatchState};
use super::workspace::{WorkspaceAction, WorkspaceState};
use crate::commands::auth::{api_key_name, machine_name};
use crate::config::Settings;
use crate::consent;
use crate::update::{self, UpdateBanner, UpdateOutcome};

pub const DOCS_URL: &str = "https://cookbook.cerebellar.si";

/// The first words `spine` itself understands, so a line without a slash can run as one.
const SPINE_WORDS: &[&str] = &[
    "project",
    "experience",
    "exp",
    "decide",
    "ask",
    "outcome",
    "auth",
    "org",
    "usage",
    "billing",
    "update",
    "version",
    "help",
    "--help",
    "-h",
    "--version",
    "-V",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// What a command printed.
    Out,
    Error,
    /// A remark of this screen's own.
    Note,
    Done,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// A line as it was typed.
    Typed(String),
    Line(Tone, String),
    /// An experience or run being followed, with the last state seen.
    Follow {
        job: u64,
        target_id: String,
        experience: Option<Value>,
        run: Option<Value>,
        ended: bool,
        error: Option<String>,
    },
    /// The commands and the keys.
    Help,
    /// Projects, experiences, tasks, runs or models, drawn as a list.
    Table(Table),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConsentState {
    pub checked: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Screen {
    Consent(ConsentState),
    SignIn(SignIn),
    Home,
    Workspace(Box<WorkspaceState>),
    Usage(Box<UsageState>),
    Watch(Box<WatchState>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignIn {
    pub choice: usize,
    pub stage: Stage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage {
    Choose,
    /// Waiting for a key to be pasted. `opened` says the console page was opened in the
    /// browser; `link` is where to make a key either way.
    Paste {
        opened: bool,
        link: String,
        error: Option<String>,
        checking: bool,
    },
}

/// The ways in, as the sign-in screen lists them: a name and a line under it.
pub const SIGN_IN_CHOICES: [(&str, &str); 2] = [
    (
        "Sign in with Cerebellar",
        "Opens the console to create a key for this machine",
    ),
    ("Paste an API key", "Use a key you already have"),
];

/// One line of text being typed, with a cursor counted in characters.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Input {
    pub text: String,
    pub cursor: usize,
}

impl Input {
    fn byte(&self, chars: usize) -> usize {
        self.text
            .char_indices()
            .nth(chars)
            .map_or(self.text.len(), |(at, _)| at)
    }

    pub fn insert(&mut self, c: char) {
        let at = self.byte(self.cursor);
        self.text.insert(at, c);
        self.cursor += 1;
    }

    /// Pasted text goes in as one line: a line break becomes a space, other controls go.
    pub fn insert_str(&mut self, text: &str) {
        for c in text.chars() {
            match c {
                '\n' | '\r' | '\t' => self.insert(' '),
                c if c.is_control() => {}
                c => self.insert(c),
            }
        }
    }

    pub fn backspace(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
            let at = self.byte(self.cursor);
            self.text.remove(at);
        }
    }

    pub fn delete(&mut self) {
        if self.cursor < self.text.chars().count() {
            let at = self.byte(self.cursor);
            self.text.remove(at);
        }
    }

    /// Ctrl-W: the word before the cursor, and the spaces after it.
    pub fn delete_word(&mut self) {
        let chars: Vec<char> = self.text.chars().collect();
        let mut start = self.cursor;
        while start > 0 && chars[start - 1].is_whitespace() {
            start -= 1;
        }
        while start > 0 && !chars[start - 1].is_whitespace() {
            start -= 1;
        }
        let (from, to) = (self.byte(start), self.byte(self.cursor));
        self.text.replace_range(from..to, "");
        self.cursor = start;
    }

    pub fn left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn right(&mut self) {
        self.cursor = (self.cursor + 1).min(self.text.chars().count());
    }

    pub fn home(&mut self) {
        self.cursor = 0;
    }

    pub fn end(&mut self) {
        self.cursor = self.text.chars().count();
    }

    pub fn set(&mut self, text: impl Into<String>) {
        self.text = text.into();
        self.end();
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

/// What is under way: a command, or a run being followed.
pub struct Running {
    pub job: u64,
    pub label: String,
    pub since: Instant,
    handle: Handle,
    /// A `/logout` ends at the sign-in screen when it works.
    logout: bool,
    /// A list the interface draws itself: what the command prints is kept, not shown.
    list: Option<Kind>,
    printed: Vec<String>,
    /// The command as run, and the question it asked: commands here have no one to
    /// answer them, so the interface asks it instead and runs the command again with -y.
    words: Vec<String>,
    asked: Option<String>,
    /// Indices in `App::items` of lines emitted on stderr by this job; kept as muted notes
    /// on success and promoted to errors if the command exits with a non-zero status.
    stderr_items: Vec<usize>,
}

/// A command waiting for a yes: run again with -y if it comes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub words: Vec<String>,
    pub question: String,
}

/// `Delete the task?` from the line `Delete the task? [y/N]:` that a command prints
/// when it asks before it deletes or stops something.
fn question_in(line: &str) -> Option<String> {
    let question = line.trim_end().strip_suffix("[y/N]:")?.trim_end();
    (!question.is_empty()).then(|| question.to_string())
}

fn contains_ipv4(text: &str) -> bool {
    text.split(|c: char| !c.is_ascii_digit() && c != '.')
        .any(|tok| {
            let mut parts = tok.split('.');
            let ok = (0..4).all(|_| parts.next().is_some_and(|p| p.parse::<u8>().is_ok()));
            ok && parts.next().is_none()
        })
}

/// Defense-in-depth scrub for subprocess stderr shown in the TUI transcript so
/// raw URLs, IPs, localhost, API paths, and `SPINE_BASE_URL` never leak even if
/// a command does not convert through `ApiError`.
fn sanitize_stderr_line(text: String) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Some(text);
    }
    let lower = trimmed.to_ascii_lowercase();
    let leaks_network = lower.contains("http://")
        || lower.contains("https://")
        || lower.contains("spine_base_url")
        || lower.contains("localhost")
        || lower.contains("/v1/")
        || contains_ipv4(&lower);
    if !leaks_network {
        return Some(text);
    }
    if lower.starts_with("details:") || lower.starts_with("check the network connection") {
        return None;
    }
    if lower.starts_with("error:") {
        return Some("Error: The request could not be completed. Please try again.".into());
    }
    Some("Check your configuration and connection, then try again.".into())
}

pub struct App {
    pub settings: Settings,
    pub screen: Screen,
    pub input: Input,
    /// The key being pasted on the sign-in screen; drawn as dots.
    pub secret: Input,
    history: Vec<String>,
    browsing: Option<usize>,
    /// The chosen row of the command list.
    pub choice: usize,
    pub items: Vec<Item>,
    /// How many lines the transcript is scrolled up from its end.
    pub scroll: usize,
    pub profile: Option<Profile>,
    pub profile_error: Option<String>,
    /// The key in use, once the server has said it is no longer accepted.
    rejected_key: Option<String>,
    pub key: Option<String>,
    pub running: Option<Running>,
    pub pending: Option<Pending>,
    /// The width the transcript is drawn at; the event loop keeps it current.
    pub width: u16,
    pub cwd: String,
    pub version: &'static str,
    pub update_banner: Option<UpdateBanner>,
    pub born: Instant,
    pub quit: bool,
    pub declined_consent: bool,
    next_job: u64,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

/// A key from the environment is used before a stored one, so signing in would not replace it.
const ENVIRONMENT_KEY_REJECTED: &str =
    "The API key set in this terminal's environment was rejected. Replace it, then start spine again.";

impl App {
    pub fn new(settings: Settings) -> Self {
        let (tx, rx) = mpsc::channel();
        if !consent::is_accepted(&settings) && consent::env_accepts_current(&settings) {
            let _ = consent::record_acceptance(&settings);
        }
        let accepted = consent::is_accepted(&settings);
        let key = settings
            .resolve_credential()
            .ok()
            .flatten()
            .map(|credential| credential.key);
        let screen = if !accepted {
            Screen::Consent(ConsentState::default())
        } else if key.is_some() {
            Screen::Workspace(Box::new(WorkspaceState::new()))
        } else {
            Screen::SignIn(SignIn {
                choice: 0,
                stage: Stage::Choose,
            })
        };
        let mut app = Self {
            settings,
            screen,
            input: Input::default(),
            secret: Input::default(),
            history: Vec::new(),
            browsing: None,
            choice: 0,
            items: Vec::new(),
            scroll: 0,
            profile: None,
            profile_error: None,
            rejected_key: None,
            key,
            running: None,
            pending: None,
            width: 80,
            cwd: current_dir(),
            version: env!("CARGO_PKG_VERSION"),
            update_banner: None,
            born: Instant::now(),
            quit: false,
            declined_consent: false,
            next_job: 0,
            tx,
            rx,
        };
        if accepted {
            app.refresh_profile();
            if matches!(app.screen, Screen::Workspace(_)) {
                app.refresh_workspace();
            }
        }
        app
    }

    pub fn start_auto_update(&mut self) {
        if update::is_tui_auto_update_allowed(&self.settings) {
            jobs::auto_update(self.settings.clone(), self.tx.clone());
        }
    }

    fn refresh_profile(&mut self) {
        if let Some(key) = &self.key {
            jobs::profile(self.settings.clone(), key.clone(), self.tx.clone());
        }
    }

    fn refresh_workspace(&mut self) {
        if let Some(key) = &self.key {
            jobs::workspace_load(self.settings.clone(), key.clone(), self.tx.clone());
        }
    }

    pub fn signed_in(&self) -> bool {
        self.key.is_some()
    }

    /// The command list is open while a slash command's name is being typed.
    pub fn palette_open(&self) -> bool {
        self.screen == Screen::Home
            && self.input.text.starts_with('/')
            && !self.input.text.contains(char::is_whitespace)
    }

    pub fn palette(&self) -> Vec<&'static Command> {
        if self.palette_open() {
            palette::matching(&self.input.text[1..])
        } else {
            Vec::new()
        }
    }

    /// Event-loop poll interval: brisk while a spinner or live watch is active, calm at rest.
    pub fn poll_interval_ms(&self) -> u64 {
        let animating = self.running.is_some()
            || matches!(self.screen, Screen::Watch(_))
            || matches!(&self.screen, Screen::Usage(u) if u.loading)
            || matches!(
                self.screen,
                Screen::SignIn(SignIn {
                    stage: Stage::Paste { checking: true, .. },
                    ..
                })
            )
            || matches!(
                &self.screen,
                Screen::Workspace(ws)
                    if ws.loading
                        || ws.busy
                        || ws.experiences.iter().any(|e| {
                            matches!(
                                e.get("stage").and_then(Value::as_str),
                                Some("setting_up" | "training" | "updating")
                            )
                        })
            );
        if animating {
            80
        } else {
            240
        }
    }

    /// Take in what the work off this thread has sent.
    pub fn pump(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            self.receive(msg);
        }
    }

    fn receive(&mut self, msg: Msg) {
        match msg {
            Msg::Profile(Ok(profile)) => {
                self.profile = Some(profile);
                self.profile_error = None;
                self.rejected_key = None;
            }
            Msg::Profile(Err(error)) => self.profile_error = Some(error),
            // An answer about a key that has been replaced since says nothing about this one.
            Msg::KeyRejected(key) if self.key.as_ref() == Some(&key) => {
                self.profile = None;
                self.profile_error = Some(
                    if self.settings.uses_environment_key() {
                        ENVIRONMENT_KEY_REJECTED
                    } else {
                        "Your API key was rejected. Sign in again with /login."
                    }
                    .into(),
                );
                self.rejected_key = Some(key);
            }
            Msg::KeyRejected(_) => {}
            Msg::SignedIn(Ok(signed)) => {
                self.key = self
                    .settings
                    .resolve_credential()
                    .ok()
                    .flatten()
                    .map(|credential| credential.key);
                self.secret.clear();
                self.screen = Screen::Workspace(Box::new(WorkspaceState::new()));
                self.items.push(Item::Line(
                    Tone::Done,
                    format!(
                        "Signed in as {}. This machine now uses the key '{}'.",
                        signed.email, signed.key_name
                    ),
                ));
                self.profile = None;
                self.profile_error = None;
                self.rejected_key = None;
                self.refresh_profile();
                self.refresh_workspace();
            }
            Msg::SignedIn(Err(error)) => {
                if let Screen::SignIn(SignIn {
                    stage:
                        Stage::Paste {
                            error: shown,
                            checking,
                            ..
                        },
                    ..
                }) = &mut self.screen
                {
                    *shown = Some(error);
                    *checking = false;
                }
            }
            Msg::Line { job, text, error } => {
                let Some(running) = self.running.as_mut().filter(|running| running.job == job)
                else {
                    return;
                };
                if running.asked.is_some() {
                    // What a command says after its question went unanswered
                    // ("Nothing was deleted.") is not shown: the interface asks.
                } else if let Some(question) = question_in(&text) {
                    running.asked = Some(question);
                } else if running.list.is_some() && !error {
                    running.printed.push(text);
                } else if error {
                    if let Some(clean) = sanitize_stderr_line(text) {
                        running.stderr_items.push(self.items.len());
                        self.items.push(Item::Line(Tone::Note, clean));
                    }
                } else {
                    self.items.push(Item::Line(Tone::Out, text));
                }
            }
            Msg::Exited { job, code } => {
                let Some(running) = self.running.take_if(|running| running.job == job) else {
                    return;
                };
                if code != 0 && code != 130 {
                    for idx in &running.stderr_items {
                        if let Some(Item::Line(tone, _)) = self.items.get_mut(*idx) {
                            *tone = Tone::Error;
                        }
                    }
                }
                self.refresh_profile();
                if code == 130 {
                    self.items.push(Item::Line(Tone::Note, "Stopped.".into()));
                } else if let Some(question) = running.asked.filter(|_| code == 0) {
                    self.items.push(Item::Line(
                        Tone::Note,
                        format!("{question} Type y and Enter to go ahead; anything else keeps it."),
                    ));
                    self.pending = Some(Pending {
                        words: running.words,
                        question,
                    });
                } else if let Some(kind) = running.list {
                    let printed = running.printed.join("\n");
                    let drawn = serde_json::from_str::<Value>(&printed)
                        .ok()
                        .and_then(|json| lists::table(kind, &json));
                    match drawn {
                        Some(table) => self.items.push(Item::Table(table)),
                        None => {
                            for line in running.printed {
                                self.items.push(Item::Line(Tone::Out, line));
                            }
                        }
                    }
                } else if running.logout && code == 0 {
                    self.key = self
                        .settings
                        .resolve_credential()
                        .ok()
                        .flatten()
                        .map(|credential| credential.key);
                    self.profile = None;
                    if self.key.is_none() {
                        self.screen = Screen::SignIn(SignIn {
                            choice: 0,
                            stage: Stage::Choose,
                        });
                    } else {
                        self.refresh_profile();
                        if matches!(self.screen, Screen::Workspace(_)) {
                            self.refresh_workspace();
                        }
                    }
                }
            }
            Msg::Run { job, run } => {
                let clean = crate::commands::format::sanitize_run(&run);
                if let Some(Item::Follow { run: seen, .. }) = self.follow_item(job) {
                    *seen = Some(clean.clone());
                }
                if let Screen::Watch(state) = &mut self.screen {
                    if state.job == job {
                        state.update_run(clean);
                    }
                }
            }
            Msg::ExperienceWatch {
                job,
                status,
                updates,
            } => {
                let clean = crate::opaque::sanitize_experience_status(&status);
                if let Some(Item::Follow {
                    experience: seen, ..
                }) = self.follow_item(job)
                {
                    *seen = Some(clean.clone());
                }
                if let Screen::Watch(state) = &mut self.screen {
                    if state.job == job {
                        state.update_experience(clean, Some(updates));
                    }
                }
            }
            Msg::Followed { job, error } => {
                if let Some(Item::Follow {
                    ended,
                    error: shown,
                    ..
                }) = self.follow_item(job)
                {
                    *ended = true;
                    *shown = error.clone();
                }
                if let Screen::Watch(state) = &mut self.screen {
                    if state.job == job {
                        state.ended = true;
                        if error.is_some() {
                            state.error = error;
                        }
                    }
                }
                if self.running.take_if(|running| running.job == job).is_some() {
                    self.refresh_profile();
                }
            }
            Msg::Cancelled { job, result } => match result {
                Ok(value) => {
                    let is_exp = value.get("experience_id").is_some();
                    let clean = if is_exp {
                        crate::opaque::sanitize_experience_status(&value)
                    } else {
                        crate::commands::format::sanitize_run(&value)
                    };
                    if let Some(Item::Follow {
                        experience, run, ..
                    }) = self.follow_item(job)
                    {
                        if is_exp {
                            *experience = Some(clean.clone());
                        } else {
                            *run = Some(clean.clone());
                        }
                    }
                    if let Screen::Watch(state) = &mut self.screen {
                        if state.job == job {
                            state.apply_cancel_ok(clean);
                        }
                    }
                }
                Err(error) => {
                    if let Screen::Watch(state) = &mut self.screen {
                        if state.job == job {
                            state.apply_cancel_err(error);
                        }
                    }
                }
            },
            Msg::Workspace(ws_msg) => match *ws_msg {
                WorkspaceMsg::Loaded(result) => {
                    let mut load_first = None;
                    if let Screen::Workspace(state) = &mut self.screen {
                        match result {
                            Ok((projects, experiences, usage)) => {
                                load_first =
                                    state.apply_loaded_with_usage(projects, experiences, usage);
                            }
                            Err(err) => state.apply_error(err),
                        }
                    }
                    if let (Some(exp_id), Some(key)) = (load_first, self.key.clone()) {
                        jobs::workspace_load_experience(
                            self.settings.clone(),
                            key,
                            exp_id,
                            self.tx.clone(),
                        );
                    }
                }
                WorkspaceMsg::ExperienceLoaded {
                    experience_id,
                    result,
                } => {
                    if let Screen::Workspace(state) = &mut self.screen {
                        match result {
                            Ok((status, updates)) => {
                                state.apply_experience_loaded(&experience_id, status, updates);
                            }
                            Err(err) => state.apply_error(err),
                        }
                    }
                }
                WorkspaceMsg::UpdateSent {
                    experience_id,
                    result,
                } => {
                    let ok = result.is_ok();
                    if let Screen::Workspace(state) = &mut self.screen {
                        match result {
                            Ok(response) => state.apply_update_sent(&experience_id, response),
                            Err(err) => state.apply_error(err),
                        }
                    }
                    if ok {
                        if let Some(key) = self.key.clone() {
                            jobs::workspace_load_experience(
                                self.settings.clone(),
                                key,
                                experience_id,
                                self.tx.clone(),
                            );
                        }
                        self.refresh_profile();
                    }
                }
                WorkspaceMsg::StateChanged {
                    experience_id,
                    result,
                } => {
                    let ok = result.is_ok();
                    if let Screen::Workspace(state) = &mut self.screen {
                        match result {
                            Ok(status) => state.apply_state_changed(&experience_id, status),
                            Err(err) => state.apply_error(err),
                        }
                    }
                    if ok {
                        self.refresh_profile();
                    }
                }
                WorkspaceMsg::DecideResult {
                    experience_id,
                    result,
                } => {
                    if let Screen::Workspace(state) = &mut self.screen {
                        match result {
                            Ok(decision) => state.apply_decide_result(&experience_id, decision),
                            Err(err) => state.apply_error(err),
                        }
                    }
                }
            },
            Msg::Usage(usage_msg) => {
                if let Screen::Usage(state) = &mut self.screen {
                    match *usage_msg {
                        UsageMsg::Loaded(report) => state.apply_loaded(report),
                        UsageMsg::Unsupported => state.apply_unsupported(),
                        UsageMsg::Error(err) => state.apply_error(err),
                    }
                }
            }
            Msg::UpdateBanner(banner) => {
                if banner.is_some()
                    || !matches!(self.update_banner, Some(UpdateBanner::Installed(_)))
                {
                    self.update_banner = banner;
                }
            }
            Msg::UpdateFinished { job, result } => {
                if self.running.take_if(|running| running.job == job).is_none() {
                    return;
                }
                match result {
                    Ok(UpdateOutcome::UpToDate { current, .. }) => {
                        self.update_banner = None;
                        self.say(Tone::Done, format!("spine v{current} is up to date."));
                    }
                    Ok(UpdateOutcome::Available {
                        current, latest, ..
                    }) => {
                        if !matches!(self.update_banner, Some(UpdateBanner::Installed(_))) {
                            self.update_banner = Some(UpdateBanner::Available(latest.to_string()));
                        }
                        self.say(
                            Tone::Note,
                            format!(
                                "Update available: v{current} -> v{latest}. Run /update to install it."
                            ),
                        );
                    }
                    Ok(UpdateOutcome::Updated { from, to, .. }) => {
                        self.update_banner = Some(UpdateBanner::Installed(to.to_string()));
                        self.say(
                            Tone::Done,
                            format!(
                                "Updated spine from v{from} to v{to}. Restart Spine to use the new version."
                            ),
                        );
                    }
                    Err(error) => {
                        self.say(Tone::Error, error);
                    }
                }
            }
        }
    }

    fn follow_item(&mut self, job: u64) -> Option<&mut Item> {
        self.items
            .iter_mut()
            .rev()
            .find(|item| matches!(item, Item::Follow { job: j, .. } if *j == job))
    }

    pub fn paste(&mut self, text: &str) {
        match &mut self.screen {
            Screen::Consent(_) => {}
            Screen::SignIn(SignIn {
                stage: Stage::Paste {
                    checking: false, ..
                },
                ..
            }) => self.secret.insert_str(text.trim()),
            Screen::SignIn(_) => {}
            Screen::Home => {
                self.input.insert_str(text);
                self.choice = 0;
            }
            Screen::Watch(_) | Screen::Usage(_) => {}
            Screen::Workspace(state) => state.paste(text),
        }
    }

    pub fn key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        // Consent screen is an unbypassable gate: handle every key here first so
        // Ctrl+Q / Ctrl+C / d / q exit with declined_consent = true, and Esc / Tab /
        // g / / cannot escape into SignIn, Workspace, Usage, or Home.
        if let Screen::Consent(mut state) = self.screen.clone() {
            self.consent_key(&mut state, key, ctrl);
            if !self.quit && matches!(self.screen, Screen::Consent(_)) {
                self.screen = Screen::Consent(state);
            }
            return;
        }
        if ctrl && key.code == KeyCode::Char('q') {
            self.quit = true;
            return;
        }
        if let Screen::Watch(state) = &mut self.screen {
            let action = state.handle_key(key);
            let job = state.job;
            let target_id = state.target_id.clone();
            let is_exp = state.is_experience();
            match action {
                WatchAction::None => {}
                WatchAction::Quit => self.quit = true,
                WatchAction::Detach => self.detach_watch(job),
                WatchAction::RequestCancel => {
                    if let Some(key) = self.key.clone() {
                        if is_exp {
                            jobs::pause_experience(
                                self.settings.clone(),
                                key,
                                target_id,
                                job,
                                self.tx.clone(),
                            );
                        } else {
                            jobs::cancel_run(
                                self.settings.clone(),
                                key,
                                target_id,
                                job,
                                self.tx.clone(),
                            );
                        }
                    }
                }
            }
            return;
        }
        if let Screen::Usage(state) = &mut self.screen {
            let return_ws = state.return_to_workspace;
            let action = state.handle_key(key);
            match action {
                UsageAction::None => {}
                UsageAction::Quit => self.quit = true,
                UsageAction::Back => {
                    if return_ws && self.key.is_some() {
                        self.open_workspace();
                    } else {
                        self.screen = Screen::Home;
                    }
                }
                UsageAction::OpenHome { prefill } => {
                    self.screen = Screen::Home;
                    if let Some(ch) = prefill {
                        self.input.set(ch.to_string());
                        self.choice = 0;
                    }
                }
                UsageAction::Reload(days) => {
                    if let Some(key) = self.key.clone() {
                        jobs::load_usage(self.settings.clone(), key, days, self.tx.clone());
                    }
                }
            }
            return;
        }
        if let Screen::Workspace(state) = &mut self.screen {
            let action = state.handle_key(key);
            self.apply_workspace_action(action);
            return;
        }
        match self.screen.clone() {
            Screen::Consent(_) => {}
            Screen::SignIn(sign_in) => self.sign_in_key(sign_in, key, ctrl),
            Screen::Home => self.home_key(key, ctrl),
            Screen::Watch(_) | Screen::Workspace(_) | Screen::Usage(_) => {}
        }
    }

    fn consent_key(&mut self, state: &mut ConsentState, key: KeyEvent, ctrl: bool) {
        match key.code {
            KeyCode::Char('c') | KeyCode::Char('q') if ctrl => {
                self.declined_consent = true;
                self.quit = true;
            }
            KeyCode::Char('d') | KeyCode::Char('D') | KeyCode::Char('q') | KeyCode::Char('Q')
                if !ctrl =>
            {
                self.declined_consent = true;
                self.quit = true;
            }
            KeyCode::Char(' ') => {
                state.checked = !state.checked;
                state.error = None;
            }
            KeyCode::Enter => {
                if !state.checked {
                    state.error = Some(
                        "Press Space to agree to the Terms of Use and Privacy Policy first, or press d / q to decline."
                            .into(),
                    );
                    return;
                }
                match consent::record_acceptance(&self.settings) {
                    Ok(_) => {
                        if let Some(key) = self.key.clone() {
                            jobs::sync_legal_consent(self.settings.clone(), key, "tui");
                            self.screen = Screen::Workspace(Box::new(WorkspaceState::new()));
                            self.refresh_profile();
                            self.refresh_workspace();
                        } else {
                            self.screen = Screen::SignIn(SignIn {
                                choice: 0,
                                stage: Stage::Choose,
                            });
                        }
                        self.start_auto_update();
                    }
                    Err(err) => {
                        state.error = Some(err.message);
                    }
                }
            }
            _ => {}
        }
    }

    fn apply_workspace_action(&mut self, action: WorkspaceAction) {
        match action {
            WorkspaceAction::None => {}
            WorkspaceAction::Quit => self.quit = true,
            WorkspaceAction::OpenHome { prefill } => {
                self.screen = Screen::Home;
                if let Some(text) = prefill {
                    self.input.set(text);
                    self.choice = 0;
                }
            }
            WorkspaceAction::OpenUsage => self.open_usage(14, true),
            WorkspaceAction::Reload => self.refresh_workspace(),
            WorkspaceAction::LoadExperience(experience_id) => {
                if let Some(key) = self.key.clone() {
                    jobs::workspace_load_experience(
                        self.settings.clone(),
                        key,
                        experience_id,
                        self.tx.clone(),
                    );
                }
            }
            WorkspaceAction::SendUpdate {
                experience_id,
                message,
                kind,
            } => {
                if let Some(key) = self.key.clone() {
                    jobs::workspace_send_update(
                        self.settings.clone(),
                        key,
                        experience_id,
                        message,
                        kind,
                        self.tx.clone(),
                    );
                }
            }
            WorkspaceAction::TogglePause {
                experience_id,
                action,
            } => {
                if let Some(key) = self.key.clone() {
                    jobs::workspace_set_state(
                        self.settings.clone(),
                        key,
                        experience_id,
                        action,
                        self.tx.clone(),
                    );
                }
            }
            WorkspaceAction::WatchExperience(experience_id) => {
                let (seed_detail, seed_updates, token_summary) = match &self.screen {
                    Screen::Workspace(ws) => (
                        ws.active_detail().cloned(),
                        ws.updates.clone(),
                        ws.token_usage
                            .as_ref()
                            .map(|u| (u.totals.today_tokens, u.totals.week_tokens)),
                    ),
                    _ => (None, Vec::new(), None),
                };
                self.follow_with_origin(
                    experience_id,
                    true,
                    seed_detail,
                    seed_updates,
                    token_summary,
                );
            }
            WorkspaceAction::TestDecide {
                experience_id,
                state,
            } => {
                if let Some(key) = self.key.clone() {
                    jobs::workspace_decide(
                        self.settings.clone(),
                        key,
                        experience_id,
                        state,
                        self.tx.clone(),
                    );
                }
            }
        }
    }

    fn detach_watch(&mut self, job: u64) {
        let back_to_workspace = matches!(
            &self.screen,
            Screen::Watch(state) if state.return_to_workspace
        );
        if let Some(running) = self.running.take_if(|running| running.job == job) {
            running.handle.stop();
        }
        if let Some(Item::Follow { ended, .. }) = self.follow_item(job) {
            *ended = true;
        }
        if back_to_workspace && self.key.is_some() {
            self.open_workspace();
        } else {
            self.screen = Screen::Home;
        }
    }

    fn sign_in_key(&mut self, mut state: SignIn, key: KeyEvent, ctrl: bool) {
        match &mut state.stage {
            Stage::Choose => match key.code {
                KeyCode::Char('c') if ctrl => self.quit = true,
                KeyCode::Up | KeyCode::BackTab => {
                    state.choice = state
                        .choice
                        .checked_sub(1)
                        .unwrap_or(SIGN_IN_CHOICES.len() - 1)
                }
                KeyCode::Down | KeyCode::Tab => {
                    state.choice = (state.choice + 1) % SIGN_IN_CHOICES.len()
                }
                KeyCode::Char('k') => {
                    state.choice = state
                        .choice
                        .checked_sub(1)
                        .unwrap_or(SIGN_IN_CHOICES.len() - 1)
                }
                KeyCode::Char('j') => state.choice = (state.choice + 1) % SIGN_IN_CHOICES.len(),
                KeyCode::Enter => {
                    let (opened, link) = if state.choice == 0 {
                        let link = self
                            .settings
                            .new_api_key_url(&api_key_name(&machine_name()));
                        (!self.settings.no_browser && jobs::open(&link), link)
                    } else {
                        (false, self.settings.api_keys_url())
                    };
                    state.stage = Stage::Paste {
                        opened,
                        link,
                        error: None,
                        checking: false,
                    };
                }
                KeyCode::Esc => {
                    self.screen = Screen::Home;
                    if !self.signed_in() {
                        self.items.push(Item::Line(
                            Tone::Note,
                            "Signed out. Most commands need a key; /login signs in.".into(),
                        ));
                    }
                    return;
                }
                _ => {}
            },
            Stage::Paste {
                error, checking, ..
            } => {
                if *checking {
                    if ctrl && key.code == KeyCode::Char('c') {
                        self.quit = true;
                    }
                    return;
                }
                match key.code {
                    KeyCode::Char('c') if ctrl => self.quit = true,
                    KeyCode::Char('u') if ctrl => self.secret.clear(),
                    KeyCode::Esc => {
                        self.secret.clear();
                        state.stage = Stage::Choose;
                    }
                    KeyCode::Enter => {
                        if self.secret.text.trim().is_empty() {
                            *error = Some("Paste the key first.".into());
                        } else {
                            *error = None;
                            *checking = true;
                            jobs::sign_in(
                                self.settings.clone(),
                                self.secret.text.clone(),
                                self.rejected_key.clone(),
                                self.tx.clone(),
                            );
                        }
                    }
                    KeyCode::Backspace => self.secret.backspace(),
                    KeyCode::Char(c) if !ctrl => {
                        self.secret.insert(c);
                        *error = None;
                    }
                    _ => {}
                }
            }
        }
        self.screen = Screen::SignIn(state);
    }

    fn home_key(&mut self, key: KeyEvent, ctrl: bool) {
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let open = self.palette_open();
        let found = self.palette().len();
        match key.code {
            KeyCode::Char('c') if ctrl => {
                if let Some(running) = &self.running {
                    running.handle.stop();
                } else if !self.input.is_empty() {
                    self.input.clear();
                } else {
                    self.quit = true;
                }
            }
            KeyCode::Char('d') if ctrl && self.input.is_empty() => self.quit = true,
            KeyCode::Char('l') if ctrl => {
                self.items.clear();
                self.scroll = 0;
                if let Some(running) = &mut self.running {
                    running.stderr_items.clear();
                }
            }
            KeyCode::Char('a') if ctrl => self.input.home(),
            KeyCode::Char('e') if ctrl => self.input.end(),
            KeyCode::Char('u') if ctrl => self.input.clear(),
            KeyCode::Char('w') if ctrl => self.input.delete_word(),
            KeyCode::Esc => {
                if self.pending.take().is_some() {
                    self.input.clear();
                    self.say(Tone::Note, "Nothing was changed.");
                } else if open {
                    self.input.clear();
                } else if let Some(running) = &self.running {
                    running.handle.stop();
                }
            }
            KeyCode::Enter => self.submit(),
            KeyCode::Tab => self.complete(),
            // In the list, unless a line from the history is being recalled.
            KeyCode::Up if open && found > 0 && self.browsing.is_none() => {
                self.choice = self.choice.checked_sub(1).unwrap_or(found - 1)
            }
            KeyCode::Down if open && found > 0 && self.browsing.is_none() => {
                self.choice = (self.choice + 1) % found
            }
            KeyCode::Up => self.recall(true),
            KeyCode::Down => self.recall(false),
            KeyCode::PageUp => self.scroll += 10,
            KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(10),
            KeyCode::Left => self.input.left(),
            KeyCode::Right => self.input.right(),
            KeyCode::Home => self.input.home(),
            KeyCode::End => self.input.end(),
            KeyCode::Backspace => {
                self.input.backspace();
                self.choice = 0;
            }
            KeyCode::Delete => self.input.delete(),
            KeyCode::Char(c) if !ctrl && !alt => {
                self.input.insert(c);
                self.choice = 0;
                self.browsing = None;
            }
            _ => {}
        }
    }

    /// Tab: the chosen command's name, ready for what it takes.
    fn complete(&mut self) {
        if let Some(command) = self.palette().get(self.choice) {
            let text = if command.args.is_empty() {
                format!("/{}", command.name)
            } else {
                format!("/{} ", command.name)
            };
            self.input.set(text);
            self.choice = 0;
        }
    }

    /// Up and Down outside the list: the lines typed before.
    fn recall(&mut self, older: bool) {
        if self.history.is_empty() {
            return;
        }
        let at = match (self.browsing, older) {
            (None, true) => Some(self.history.len() - 1),
            (None, false) => None,
            (Some(at), true) => Some(at.saturating_sub(1)),
            (Some(at), false) if at + 1 < self.history.len() => Some(at + 1),
            (Some(_), false) => None,
        };
        self.browsing = at;
        match at {
            Some(at) => self.input.set(self.history[at].clone()),
            None => self.input.clear(),
        }
    }

    fn submit(&mut self) {
        let mut line = self.input.text.trim().to_string();
        if let Some(pending) = self.pending.take() {
            if matches!(line.to_lowercase().as_str(), "y" | "yes") {
                self.input.clear();
                self.items.push(Item::Typed(line));
                let mut words = pending.words;
                words.push("-y".into());
                return self.spine(words, false);
            }
            self.say(Tone::Note, "Nothing was changed.");
        }
        if line.is_empty() {
            return;
        }
        // Enter on a list row that is not what was typed takes that row first.
        if let Some(command) = self.palette().get(self.choice) {
            if line != format!("/{}", command.name) {
                if command.args.is_empty() {
                    line = format!("/{}", command.name);
                } else {
                    self.input.set(format!("/{} ", command.name));
                    self.choice = 0;
                    return;
                }
            }
        }
        self.input.clear();
        self.choice = 0;
        self.browsing = None;
        self.scroll = 0;
        if self.history.last() != Some(&line) {
            self.history.push(line.clone());
        }
        self.run_line(&line);
    }

    pub fn run_line(&mut self, line: &str) {
        self.items.push(Item::Typed(line.to_string()));
        let words = match palette::split(line.strip_prefix('/').unwrap_or(line)) {
            Ok(words) => words,
            Err(problem) => return self.say(Tone::Error, problem),
        };
        let Some((first, rest)) = words.split_first() else {
            return;
        };
        if line.starts_with('/') {
            match palette::find(first) {
                Some(command) => self.slash(command, rest),
                None => self.say(
                    Tone::Error,
                    format!("There is no /{first}. Type / to see the commands."),
                ),
            }
            return;
        }
        // A line without a slash is `spine` itself, with or without the word.
        let words: Vec<String> = if first == "spine" {
            rest.to_vec()
        } else {
            words.clone()
        };
        match words.first().map(String::as_str) {
            None => self.say(
                Tone::Note,
                "That is spine with nothing after it. Type / to see the commands.",
            ),
            Some("auth") if words.get(1).map(String::as_str) == Some("login") => self.go_sign_in(),
            Some("auth")
                if matches!(
                    words.get(1).map(String::as_str),
                    Some("switch") | Some("logout")
                ) =>
            {
                self.spine(words, true)
            }
            Some("update") => self.run_update_args(&words[1..]),
            Some(word) if SPINE_WORDS.contains(&word) => self.spine(words, false),
            Some(_) => self.say(
                Tone::Error,
                "Not a command. Type / for the commands, or a spine command such as project list.",
            ),
        }
    }

    fn slash(&mut self, command: &Command, rest: &[String]) {
        if command.signed_in && !self.signed_in() {
            return self.say(Tone::Error, "Sign in first: /login");
        }
        let wanted = command.args.split_whitespace().count();
        let takes_words = matches!(command.action, Action::Spine(_) | Action::Watch);
        if takes_words && rest.len() < wanted {
            return self.say(
                Tone::Error,
                format!("Usage: /{} {}", command.name, command.args),
            );
        }
        match command.action {
            Action::Spine(base) => {
                let mut words: Vec<String> = base.iter().map(|w| w.to_string()).collect();
                words.extend(rest.iter().cloned());
                self.spine(words, false);
            }
            Action::Workspace => self.open_workspace(),
            Action::Usage => {
                let days = parse_usage_days(rest);
                match days {
                    Ok(days) => self.open_usage(days, false),
                    Err(msg) => self.say(Tone::Error, msg),
                }
            }
            Action::Watch => self.follow(rest[0].clone()),
            Action::Open(page) => {
                let url = match page {
                    Page::Console => format!("{}/platform", self.settings.console_url),
                    Page::Docs => DOCS_URL.to_string(),
                };
                if !self.settings.no_browser && jobs::open(&url) {
                    self.say(Tone::Note, format!("Opened {url}"));
                } else {
                    self.say(Tone::Note, format!("Open {url}"));
                }
            }
            Action::Login => {
                let rejected = self.rejected_key.is_some();
                if rejected && self.settings.uses_environment_key() {
                    self.say(Tone::Error, ENVIRONMENT_KEY_REJECTED);
                } else if self.signed_in() && !rejected {
                    let who = self
                        .profile
                        .as_ref()
                        .map(|p| format!(" as {}", p.email))
                        .unwrap_or_default();
                    self.say(
                        Tone::Note,
                        format!(
                            "Already signed in{who}. Run /logout first, or 'spine auth login --add' to store another organization's key."
                        ),
                    );
                } else {
                    self.go_sign_in();
                }
            }
            Action::Logout => self.spine(vec!["auth".into(), "logout".into()], true),
            Action::Switch => {
                if rest.is_empty() {
                    self.spine(vec!["auth".into(), "list".into()], false);
                } else {
                    let mut words = vec!["auth".into(), "switch".into()];
                    words.push(rest.join(" "));
                    self.spine(words, true);
                }
            }
            Action::Update => self.run_update_args(rest),
            Action::Clear => {
                self.items.clear();
                self.scroll = 0;
                if let Some(running) = &mut self.running {
                    running.stderr_items.clear();
                }
            }
            Action::Help => self.items.push(Item::Help),
            Action::Quit => self.quit = true,
        }
    }

    fn go_sign_in(&mut self) {
        self.items.pop_if(|item| matches!(item, Item::Typed(_)));
        self.screen = Screen::SignIn(SignIn {
            choice: 0,
            stage: Stage::Choose,
        });
    }

    fn say(&mut self, tone: Tone, text: impl Into<String>) {
        self.items.push(Item::Line(tone, text.into()));
    }

    fn busy(&mut self) -> bool {
        if let Some(running) = &self.running {
            let text = format!(
                "Wait for {} to finish, or press Ctrl-C to stop it.",
                running.label
            );
            self.say(Tone::Error, text);
            return true;
        }
        false
    }

    fn run_update_args(&mut self, args: &[String]) {
        let check_only = match args {
            [] => false,
            [flag] if flag == "--check" => true,
            _ => {
                self.say(Tone::Error, "Usage: /update [--check]");
                return;
            }
        };
        if self.busy() {
            return;
        }
        let job = self.job();
        let label = if check_only {
            "checking for updates".to_string()
        } else {
            "updating spine".to_string()
        };
        let handle = jobs::run_update(self.settings.clone(), check_only, job, self.tx.clone());
        self.running = Some(Running {
            job,
            label,
            since: Instant::now(),
            handle,
            logout: false,
            list: None,
            printed: Vec::new(),
            words: Vec::new(),
            asked: None,
            stderr_items: Vec::new(),
        });
    }

    fn spine(&mut self, mut words: Vec<String>, logout: bool) {
        if self.busy() {
            return;
        }
        let job = self.job();
        let label = format!("spine {}", words.join(" "));
        let asked_as = words.clone();
        let list = lists::kind_of(&words);
        if list.is_some() {
            words.extend(["-f".to_string(), "json".to_string()]);
        }
        let handle = jobs::spine(
            words,
            self.width.saturating_sub(6).max(40),
            job,
            self.tx.clone(),
        );
        self.running = Some(Running {
            job,
            label,
            since: Instant::now(),
            handle,
            logout,
            list,
            printed: Vec::new(),
            words: asked_as,
            asked: None,
            stderr_items: Vec::new(),
        });
    }

    fn follow(&mut self, target_id: String) {
        self.follow_with_origin(target_id, false, None, Vec::new(), None);
    }

    fn follow_with_origin(
        &mut self,
        target_id: String,
        return_to_workspace: bool,
        seed_detail: Option<Value>,
        seed_updates: Vec<Value>,
        token_summary: Option<(u64, u64)>,
    ) {
        if self.busy() {
            return;
        }
        let Some(key) = self.key.clone() else { return };
        let job = self.job();
        let handle = jobs::follow(
            self.settings.clone(),
            key,
            target_id.clone(),
            job,
            self.tx.clone(),
        );
        self.items.push(Item::Follow {
            job,
            target_id: target_id.clone(),
            experience: seed_detail.clone(),
            run: None,
            ended: false,
            error: None,
        });
        self.running = Some(Running {
            job,
            label: format!("following {target_id}"),
            since: Instant::now(),
            handle,
            logout: false,
            list: None,
            printed: Vec::new(),
            words: Vec::new(),
            asked: None,
            stderr_items: Vec::new(),
        });
        let mut watch = WatchState::new(job, target_id, false);
        watch.return_to_workspace = return_to_workspace;
        watch.token_summary = token_summary;
        if let Some(detail) = seed_detail {
            watch.update_experience(detail, Some(seed_updates));
        }
        self.screen = Screen::Watch(Box::new(watch));
    }

    fn open_usage(&mut self, days: u16, return_to_workspace: bool) {
        let Some(key) = self.key.clone() else {
            return;
        };
        let state = UsageState::new(days, return_to_workspace);
        self.screen = Screen::Usage(Box::new(state));
        jobs::load_usage(self.settings.clone(), key, days, self.tx.clone());
    }

    fn open_workspace(&mut self) {
        if self.key.is_none() {
            return;
        }
        self.screen = Screen::Workspace(Box::new(WorkspaceState::new()));
        self.refresh_workspace();
    }

    fn job(&mut self) -> u64 {
        self.next_job += 1;
        self.next_job
    }

    /// Stop what runs before the screen goes.
    pub fn shutdown(&mut self) {
        if let Some(running) = self.running.take() {
            running.handle.stop();
        }
    }
}

fn parse_usage_days(args: &[String]) -> Result<u16, String> {
    match args {
        [] => Ok(14),
        [raw] => raw
            .parse::<u16>()
            .ok()
            .filter(|d| (1..=90).contains(d))
            .ok_or_else(|| "Usage: /usage [--days 1..90]".to_string()),
        [flag, raw] if flag == "--days" || flag == "-d" => raw
            .parse::<u16>()
            .ok()
            .filter(|d| (1..=90).contains(d))
            .ok_or_else(|| "Usage: /usage [--days 1..90]".to_string()),
        _ => Err("Usage: /usage [--days 1..90]".to_string()),
    }
}

/// The folder spine was started in, with the home folder as `~`.
fn current_dir() -> String {
    let Ok(dir) = std::env::current_dir() else {
        return String::new();
    };
    // The folder may be reached through a link (macOS's /var is /private/var), so the home
    // folder is matched both as written and as resolved.
    let homes = std::env::home_dir()
        .into_iter()
        .flat_map(|home| [home.canonicalize().ok(), Some(home)])
        .flatten();
    for home in homes {
        if let Ok(rest) = dir.strip_prefix(&home) {
            return if rest.as_os_str().is_empty() {
                "~".into()
            } else {
                format!("~/{}", rest.display())
            };
        }
    }
    dir.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::KeyEventState;
    use std::path::PathBuf;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: ratatui::crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    /// An app with no credential and an empty credentials file, talking to nothing.
    pub(crate) fn signed_out() -> App {
        let dir = tempfile::tempdir().unwrap();
        let file: PathBuf = dir.path().join("credentials.json");
        let settings = Settings::from_lookup(
            |name| match name {
                "SPINE_CREDENTIALS_FILE" => Some(file.display().to_string()),
                "SPINE_BASE_URL" => Some("http://127.0.0.1:9".into()),
                "SPINE_ACCEPT_TERMS" => Some(consent::LEGAL_POLICY_VERSION.into()),
                _ => None,
            },
            None,
        );
        std::mem::forget(dir);
        App::new(settings)
    }

    #[test]
    fn login_opens_the_sign_in_screen_once_the_stored_key_was_rejected() {
        let mut app = signed_out();
        app.key = Some("old-key".into());
        app.screen = Screen::Home;

        // A key that works is not replaced.
        typed(&mut app, "/login");
        app.key(press(KeyCode::Enter));
        assert_eq!(app.screen, Screen::Home);
        assert!(
            matches!(app.items.last(), Some(Item::Line(_, text)) if text.contains("Already signed in"))
        );

        // What the server says about another key changes nothing.
        app.receive(Msg::KeyRejected("some-other-key".into()));
        assert_eq!((&app.rejected_key, &app.profile_error), (&None, &None));

        app.receive(Msg::KeyRejected("old-key".into()));
        assert_eq!(
            app.profile_error.as_deref(),
            Some("Your API key was rejected. Sign in again with /login.")
        );
        typed(&mut app, "/login");
        app.key(press(KeyCode::Enter));
        assert!(matches!(app.screen, Screen::SignIn(_)));
    }

    #[test]
    fn a_rejected_key_from_the_environment_is_not_replaced_by_signing_in() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("credentials.json");
        let mut app = App::new(Settings::from_lookup(
            |name| match name {
                "SPINE_CREDENTIALS_FILE" => Some(file.display().to_string()),
                "SPINE_BASE_URL" => Some("http://127.0.0.1:9".into()),
                "SPINE_ACCEPT_TERMS" => Some(consent::LEGAL_POLICY_VERSION.into()),
                "SPINE_API_KEY" => Some("env-key".into()),
                _ => None,
            },
            None,
        ));
        app.screen = Screen::Home;
        app.receive(Msg::KeyRejected("env-key".into()));
        typed(&mut app, "/login");
        app.key(press(KeyCode::Enter));
        assert_eq!(app.screen, Screen::Home);
        assert!(
            matches!(app.items.last(), Some(Item::Line(_, text)) if text == ENVIRONMENT_KEY_REJECTED)
        );
    }

    fn typed(app: &mut App, text: &str) {
        for c in text.chars() {
            app.key(press(KeyCode::Char(c)));
        }
    }

    /// A signed-out app at home, running `words` as job 7, as if the command had started.
    fn running(words: &[&str]) -> App {
        let mut app = signed_out();
        app.key(press(KeyCode::Esc));
        let words: Vec<String> = words.iter().map(|w| w.to_string()).collect();
        app.running = Some(Running {
            job: 7,
            label: format!("spine {}", words.join(" ")),
            since: Instant::now(),
            handle: Handle::default(),
            logout: false,
            list: None,
            printed: Vec::new(),
            words,
            asked: None,
            stderr_items: Vec::new(),
        });
        app
    }

    fn lines(app: &App) -> Vec<&str> {
        app.items
            .iter()
            .filter_map(|item| match item {
                Item::Line(_, text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    /// What `spine task delete` prints when nothing can answer its question.
    fn asks(app: &mut App) {
        for text in [
            "Will delete task 'Stock' and its 2 file(s), here and in the web console.",
            "Delete the task? [y/N]: ",
            "Nothing was deleted.",
        ] {
            app.receive(Msg::Line {
                job: 7,
                text: text.into(),
                error: true,
            });
        }
        app.receive(Msg::Exited { job: 7, code: 0 });
    }

    #[test]
    fn a_question_a_command_cannot_ask_is_asked_here() {
        let mut app = running(&["task", "delete", "t-1"]);
        asks(&mut app);
        assert_eq!(
            app.pending,
            Some(Pending {
                words: vec!["task".into(), "delete".into(), "t-1".into()],
                question: "Delete the task?".into(),
            })
        );
        // After the note that it is signed out: the command's words, then the question.
        let all = lines(&app);
        let shown = &all[1..];
        assert!(
            shown[0].starts_with("Will delete task 'Stock'"),
            "{shown:?}"
        );
        assert!(
            !shown
                .iter()
                .any(|t| t.contains("[y/N]") || t.contains("Nothing was deleted")),
            "{shown:?}"
        );
        assert!(shown[1].starts_with("Delete the task? Type y"), "{shown:?}");
        // Enter alone keeps it.
        app.key(press(KeyCode::Enter));
        assert!(app.pending.is_none() && app.running.is_none());
        assert_eq!(lines(&app).last(), Some(&"Nothing was changed."));
        // So does Esc.
        let mut app = running(&["run", "cancel", "run-1"]);
        asks(&mut app);
        app.key(press(KeyCode::Esc));
        assert!(app.pending.is_none());
        assert_eq!(lines(&app).last(), Some(&"Nothing was changed."));
    }

    #[test]
    fn a_yes_runs_the_command_again_with_y() {
        let mut app = running(&["task", "delete", "t-1"]);
        asks(&mut app);
        typed(&mut app, "y");
        app.key(press(KeyCode::Enter));
        assert!(app.pending.is_none());
        let again = app.running.take().expect("the command runs again");
        again.handle.stop();
        assert_eq!(again.label, "spine task delete t-1 -y");
        assert_eq!(app.items.last(), Some(&Item::Typed("y".into())));
    }

    #[test]
    fn only_a_line_that_ends_in_the_question_mark_box_is_a_question() {
        assert_eq!(
            question_in("Cancel run run-1? [y/N]: "),
            Some("Cancel run run-1?".into())
        );
        assert_eq!(
            question_in("Archive 3 experience(s)? [y/N]:"),
            Some("Archive 3 experience(s)?".into())
        );
        assert_eq!(question_in("[y/N]:"), None);
        assert_eq!(question_in("Choose [y/N]: later"), None);
    }

    #[test]
    fn without_a_key_it_opens_on_the_sign_in_screen() {
        let app = signed_out();
        assert_eq!(
            app.screen,
            Screen::SignIn(SignIn {
                choice: 0,
                stage: Stage::Choose
            })
        );
    }

    #[test]
    fn escape_continues_signed_out_and_commands_ask_for_a_key() {
        let mut app = signed_out();
        app.key(press(KeyCode::Esc));
        assert_eq!(app.screen, Screen::Home);
        typed(&mut app, "/projects");
        app.key(press(KeyCode::Enter));
        assert!(app
            .items
            .contains(&Item::Line(Tone::Error, "Sign in first: /login".into())));
        assert!(app.running.is_none());
    }

    #[test]
    fn the_list_completes_and_enter_takes_the_chosen_row() {
        let mut app = signed_out();
        app.key(press(KeyCode::Esc));
        typed(&mut app, "/wa");
        assert!(app.palette_open());
        assert_eq!(app.palette()[0].name, "watch");
        app.key(press(KeyCode::Enter));
        // It takes a run: the name is filled in and waits for it.
        assert_eq!(app.input.text, "/watch ");
        assert!(!app.palette_open());
        app.input.clear();
        typed(&mut app, "/cle");
        app.key(press(KeyCode::Enter));
        assert!(app.items.is_empty(), "/clear ran: {:?}", app.items);
    }

    #[test]
    fn arrows_move_in_the_list_and_through_the_history() {
        let mut app = signed_out();
        app.key(press(KeyCode::Esc));
        typed(&mut app, "/");
        app.key(press(KeyCode::Down));
        assert_eq!(app.choice, 1);
        app.key(press(KeyCode::Up));
        app.key(press(KeyCode::Up));
        assert_eq!(app.choice, palette::COMMANDS.len() - 1);
        app.input.clear();
        typed(&mut app, "/help");
        app.key(press(KeyCode::Enter));
        typed(&mut app, "/nothing");
        app.key(press(KeyCode::Enter));
        app.key(press(KeyCode::Up));
        assert_eq!(app.input.text, "/nothing");
        app.key(press(KeyCode::Up));
        assert_eq!(app.input.text, "/help");
        app.key(press(KeyCode::Down));
        app.key(press(KeyCode::Down));
        assert_eq!(app.input.text, "");
    }

    #[test]
    fn review_watch_filters_progress_just_like_run_info() {
        let mut app = signed_out();
        app.items.push(Item::Follow {
            job: 5,
            target_id: "r".into(),
            experience: None,
            run: None,
            ended: false,
            error: None,
        });
        app.receive(Msg::Run {
            job: 5,
            run: serde_json::json!({
                "message": "Open /tmp/private", "algorithm": "private", "progress": 40,
                "result": {"questions":["What should improve?", "Which optimizer?"]}
            }),
        });
        let Some(Item::Follow { run: Some(row), .. }) = app.follow_item(5) else {
            panic!()
        };
        assert_eq!(row["progress"], 40);
        assert_eq!(
            row["result"]["questions"],
            serde_json::json!(["What should improve?"])
        );
        assert!(!row.to_string().contains("private"));
    }

    #[test]
    fn unknown_lines_say_what_to_do() {
        let mut app = signed_out();
        app.key(press(KeyCode::Esc));
        app.run_line("/nope");
        app.run_line("hello there");
        app.run_line("/watch");
        let errors: Vec<String> = app
            .items
            .iter()
            .filter_map(|i| {
                if let Item::Line(Tone::Error, t) = i {
                    Some(t.clone())
                } else {
                    None
                }
            })
            .collect();
        assert!(errors[0].contains("There is no /nope"));
        assert!(errors[1].contains("Not a command"));
        assert_eq!(errors[2], "Sign in first: /login");
    }

    #[test]
    fn the_input_edits_by_character() {
        let mut input = Input::default();
        input.insert_str("héllo wörld\n");
        assert_eq!(input.text, "héllo wörld ");
        input.left();
        input.left();
        input.backspace();
        assert_eq!(input.text, "héllo wörd ");
        input.end();
        input.delete_word();
        assert_eq!(input.text, "héllo ");
        input.home();
        input.delete();
        assert_eq!(input.text, "éllo ");
    }

    #[test]
    fn a_pasted_key_is_kept_apart_from_the_command_line() {
        let mut app = signed_out();
        app.key(press(KeyCode::Down));
        app.key(press(KeyCode::Enter));
        assert!(matches!(
            &app.screen,
            Screen::SignIn(SignIn {
                choice: 1,
                stage: Stage::Paste { opened: false, .. }
            })
        ));
        app.paste("  mth_secret\n");
        assert_eq!(app.secret.text, "mth_secret");
        assert!(app.input.is_empty());
        app.key(press(KeyCode::Esc));
        assert!(app.secret.is_empty());
        assert!(matches!(
            &app.screen,
            Screen::SignIn(SignIn {
                stage: Stage::Choose,
                ..
            })
        ));
    }

    #[test]
    fn watch_screen_stays_opaque_and_detaches_to_home() {
        let mut app = signed_out();
        app.key(press(KeyCode::Esc));
        app.key = Some("mock-key".into());
        app.items.push(Item::Follow {
            job: 9,
            target_id: "run-7c41".into(),
            experience: None,
            run: None,
            ended: false,
            error: None,
        });
        app.running = Some(Running {
            job: 9,
            label: "following run-7c41".into(),
            since: Instant::now(),
            handle: Handle::default(),
            logout: false,
            list: None,
            printed: Vec::new(),
            words: Vec::new(),
            asked: None,
            stderr_items: Vec::new(),
        });
        app.screen = Screen::Watch(Box::new(WatchState::new(9, "run-7c41".into(), false)));

        app.receive(Msg::Run {
            job: 9,
            run: serde_json::json!({
                "id": "run-7c41",
                "task_name": "Delivery routing",
                "status": "running",
                "stage": "training",
                "progress": 75,
                "message": "Learning from your routing scenarios.",
                "metrics": {
                    "iteration": 48,
                    "total_iterations": 64,
                    "episodes": 76800,
                    "episodes_per_sec": 248.0,
                    "best": {"round": 6, "step": 48, "score": -818.4, "difference": 93.6},
                    "algorithm": "private"
                }
            }),
        });

        let Screen::Watch(state) = &app.screen else {
            panic!("expected Watch screen");
        };
        assert!(!state.run.as_ref().unwrap().to_string().contains("private"));

        // Press q to detach cleanly back to Home.
        app.key(press(KeyCode::Char('q')));
        assert_eq!(app.screen, Screen::Home);
        assert!(app.running.is_none());
        let Some(Item::Follow { ended, .. }) = app.follow_item(9) else {
            panic!("expected Follow summary in Home transcript");
        };
        assert!(*ended);

        let lines =
            super::super::view::transcript_lines(&app, 100, &super::super::theme::Theme::indexed());
        let joined: String = lines.iter().map(|l| format!("{l}\n")).collect();
        assert!(joined.contains("Delivery routing"), "{joined}");
        assert!(joined.contains("75%"), "{joined}");
        // Raw RL metrics are never rendered in the opaque transcript.
        assert!(!joined.contains("-818.4"), "leaked raw score:\n{joined}");
        assert!(!joined.contains("76800"), "leaked raw episodes:\n{joined}");
    }

    #[test]
    fn stderr_notes_stay_muted_on_success_and_turn_red_on_failure() {
        let mut ok_app = running(&["task", "import", "hf", "org/ds", "task-1"]);
        ok_app.receive(Msg::Line {
            job: 7,
            text: "Uploading org_ds_train.jsonl (2.4 KiB) to data/".into(),
            error: true,
        });
        ok_app.receive(Msg::Line {
            job: 7,
            text: "Imported 25 record(s) from huggingface and uploaded 2 file(s) to task task-1."
                .into(),
            error: false,
        });
        ok_app.receive(Msg::Exited { job: 7, code: 0 });
        assert!(ok_app.items.contains(&Item::Line(
            Tone::Note,
            "Uploading org_ds_train.jsonl (2.4 KiB) to data/".into()
        )));
        assert!(ok_app.items.contains(&Item::Line(
            Tone::Out,
            "Imported 25 record(s) from huggingface and uploaded 2 file(s) to task task-1.".into()
        )));

        let mut fail_app = running(&["task", "import", "langfuse", "task-1"]);
        fail_app.receive(Msg::Line {
            job: 7,
            text: "Langfuse public key is missing".into(),
            error: true,
        });
        fail_app.receive(Msg::Exited { job: 7, code: 1 });
        assert!(fail_app.items.contains(&Item::Line(
            Tone::Error,
            "Langfuse public key is missing".into()
        )));
    }

    #[test]
    fn workspace_tui_screen_loads_updates_pauses_and_decides_over_http() {
        use std::sync::{Arc, Mutex};
        use std::time::Duration;
        use tiny_http::{Header, Response, Server};

        let server = Arc::new(Server::http("127.0.0.1:0").unwrap());
        let port = server.server_addr().to_ip().unwrap().port();
        let base_url = format!("http://127.0.0.1:{port}");
        let stage_state = Arc::new(Mutex::new("needs_input".to_string()));
        let updates_log = Arc::new(Mutex::new(vec![serde_json::json!({
            "update_id": "upd-1",
            "seq": 1,
            "kind": "brief",
            "message": "Initial brief.",
            "file_ids": [],
            "created_at": "2026-12-18T08:00:00Z"
        })]));

        let srv = server.clone();
        let st_lock = stage_state.clone();
        let upd_lock = updates_log.clone();
        let worker = std::thread::spawn(move || {
            for mut req in srv.incoming_requests() {
                let mut body = String::new();
                let _ = req.as_reader().read_to_string(&mut body);
                let url = req.url().to_string();
                let method = req.method().as_str().to_string();
                let cur_stage = st_lock.lock().unwrap().clone();
                let cur_updates = upd_lock.lock().unwrap().clone();

                let exp_status = |st: &str| {
                    serde_json::json!({
                        "experience_id": "exp-1",
                        "project_id": "proj-1",
                        "project_slug": "logistics",
                        "name": "Delivery routing",
                        "stage": st,
                        "summary": if st == "paused" {
                            "Paused."
                        } else if st == "needs_input" {
                            "Needs one answer."
                        } else {
                            "Ready and serving."
                        },
                        "questions": if st == "needs_input" {
                            serde_json::json!([{"id": "q1", "question": "Shift cutoff?"}])
                        } else {
                            serde_json::json!([])
                        },
                        "served": st == "ready",
                        "serving": {"live": st == "ready", "status": if st == "ready" { "live" } else { "off" }},
                        "updated_at": "2026-12-18T09:00:00Z"
                    })
                };

                let reply = match (method.as_str(), url.as_str()) {
                    ("GET", "/v1/auth/whoami") => serde_json::json!({
                        "email": "ada@example.com", "user_id": "u", "org_id": "o", "org_name": "Lab"
                    }),
                    ("GET", "/v1/billing/balance") => serde_json::json!({"balance_micros": 0}),
                    ("GET", "/v1/projects") => serde_json::json!({
                        "projects": [{
                            "project_id": "proj-1", "slug": "logistics", "name": "Logistics", "summary": "Fleet", "experience_count": 1
                        }]
                    }),
                    ("GET", "/v1/experiences") => serde_json::json!({
                        "experiences": [exp_status(&cur_stage)]
                    }),
                    ("GET", "/v1/experiences/exp-1/status") => exp_status(&cur_stage),
                    ("GET", u) if u.starts_with("/v1/experiences/exp-1/updates") => {
                        serde_json::json!({"updates": cur_updates})
                    }
                    ("POST", "/v1/experiences/exp-1/updates") => {
                        let parsed: Value = serde_json::from_str(&body).unwrap();
                        *st_lock.lock().unwrap() = "ready".into();
                        upd_lock.lock().unwrap().push(serde_json::json!({
                            "update_id": "upd-2",
                            "seq": 2,
                            "kind": parsed["kind"],
                            "message": parsed["message"],
                            "file_ids": [],
                            "created_at": "2026-12-18T09:05:00Z"
                        }));
                        serde_json::json!({
                            "experience_id": "exp-1",
                            "update_id": "upd-2",
                            "update_seq": 2,
                            "kind": parsed["kind"],
                            "stage": "ready",
                            "summary": "Ready and serving.",
                            "resume_action": "resumed",
                            "files_uploaded": [],
                            "created_at": "2026-12-18T09:05:00Z"
                        })
                    }
                    ("POST", "/v1/experiences/exp-1/state") => {
                        let parsed: Value = serde_json::from_str(&body).unwrap();
                        let next = if parsed["action"] == "pause" {
                            "paused"
                        } else {
                            "ready"
                        };
                        *st_lock.lock().unwrap() = next.into();
                        exp_status(next)
                    }
                    ("POST", "/v1/experiences/exp-1/decide") => serde_json::json!({
                        "experience_id": "exp-1",
                        "decision_id": "dec-1",
                        "action": "dispatch_north",
                        "confidence": 0.91,
                        "latency_ms": 12.0,
                        "search_stats": {"secret": 1}
                    }),
                    ("GET", "/v1/tasks") => serde_json::json!({"tasks": []}),
                    ("GET", "/v1/runs") => serde_json::json!({"runs": [], "training_open": true}),
                    ("GET", "/v1/models") => serde_json::json!({"models": []}),
                    _ => serde_json::json!({"detail": "not found"}),
                };
                let mut resp = Response::from_string(reply.to_string()).with_status_code(200);
                resp.add_header(Header::from_bytes("Content-Type", "application/json").unwrap());
                let _ = req.respond(resp);
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("credentials.json");
        let settings = Settings::from_lookup(
            |name| match name {
                "SPINE_CREDENTIALS_FILE" => Some(file.display().to_string()),
                "SPINE_BASE_URL" => Some(base_url.clone()),
                "SPINE_API_KEY" => Some("mock-key-alpha-0000".into()),
                "SPINE_POLL_INTERVAL_MS" => Some("20".into()),
                "SPINE_NO_BROWSER" => Some("1".into()),
                "SPINE_ACCEPT_TERMS" => Some(consent::LEGAL_POLICY_VERSION.into()),
                _ => None,
            },
            None,
        );
        // Signed-in TUI opens directly on the Projects -> Experiences workspace.
        let mut app = App::new(settings);
        assert!(matches!(app.screen, Screen::Workspace(_)));

        let wait_until = |app: &mut App, check: &dyn Fn(&App) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                app.pump();
                if check(app) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            panic!("condition did not become true within 3s");
        };

        // 1. Loads project, experience, and detail.
        wait_until(
            &mut app,
            &|a| matches!(&a.screen, Screen::Workspace(s) if !s.loading && s.detail.is_some()),
        );

        // 2. Press 'u' to answer the clarifying question.
        app.key(press(KeyCode::Char('u')));
        typed(&mut app, "18:00 UTC");
        app.key(press(KeyCode::Enter));
        wait_until(
            &mut app,
            &|a| matches!(&a.screen, Screen::Workspace(s) if !s.busy && s.detail.as_ref().and_then(|d| d.get("stage")).and_then(Value::as_str) == Some("ready")),
        );

        // 3. Press 't' then Enter to test decide (`{}`) and verify `search_stats` is stripped.
        app.key(press(KeyCode::Char('t')));
        app.key(press(KeyCode::Enter));
        wait_until(
            &mut app,
            &|a| matches!(&a.screen, Screen::Workspace(s) if s.last_decision.is_some()),
        );
        if let Screen::Workspace(s) = &app.screen {
            let dec = s.last_decision.as_ref().unwrap();
            assert_eq!(dec["action"], "dispatch_north");
            assert!(dec.get("search_stats").is_none());
        }

        // 4. Press 'w' to watch from workspace, then 'q' to return to workspace.
        app.key(press(KeyCode::Char('w')));
        assert!(matches!(app.screen, Screen::Watch(_)));
        app.key(press(KeyCode::Char('q')));
        assert!(matches!(app.screen, Screen::Workspace(_)));
        wait_until(
            &mut app,
            &|a| matches!(&a.screen, Screen::Workspace(s) if !s.loading && s.detail.is_some()),
        );

        // 5. Press 'p' to pause.
        app.key(press(KeyCode::Char('p')));
        wait_until(
            &mut app,
            &|a| matches!(&a.screen, Screen::Workspace(s) if !s.busy && s.detail.as_ref().and_then(|d| d.get("stage")).and_then(Value::as_str) == Some("paused")),
        );

        // 5. Press '/' to jump to Home with slash palette open.
        app.key(press(KeyCode::Char('/')));
        assert_eq!(app.screen, Screen::Home);
        assert_eq!(app.input.text, "/");

        app.shutdown();
        server.unblock();
        let _ = worker.join();
    }

    #[test]
    fn tui_update_command_and_banner_states() {
        let mut app = signed_out();
        app.key(press(KeyCode::Esc));
        assert!(palette::find("update").is_some());

        // Unexpected args show usage cleanly without starting a job.
        app.run_line("/update --bogus");
        assert!(app.running.is_none());
        assert!(app
            .items
            .contains(&Item::Line(Tone::Error, "Usage: /update [--check]".into())));

        // Background banner sets monochrome badge state and preserves Installed over None.
        app.receive(Msg::UpdateBanner(Some(UpdateBanner::Available(
            "0.10.1".into(),
        ))));
        assert_eq!(
            app.update_banner,
            Some(UpdateBanner::Available("0.10.1".into()))
        );

        // Simulate an active /update job completing with an install.
        app.running = Some(Running {
            job: 42,
            label: "updating spine".into(),
            since: Instant::now(),
            handle: Handle::default(),
            logout: false,
            list: None,
            printed: Vec::new(),
            words: Vec::new(),
            asked: None,
            stderr_items: Vec::new(),
        });
        app.receive(Msg::UpdateFinished {
            job: 42,
            result: Ok(UpdateOutcome::Updated {
                from: crate::update::SemVer {
                    major: 0,
                    minor: 10,
                    patch: 0,
                },
                to: crate::update::SemVer {
                    major: 0,
                    minor: 10,
                    patch: 1,
                },
                target: "aarch64-apple-darwin".into(),
            }),
        });
        assert!(app.running.is_none());
        assert_eq!(
            app.update_banner,
            Some(UpdateBanner::Installed("0.10.1".into()))
        );
        assert!(app.items.iter().any(|item| matches!(
            item,
            Item::Line(Tone::Done, text) if text.contains("Updated spine from v0.10.0 to v0.10.1")
        )));
    }

    #[test]
    fn consent_screen_blocks_bypass_and_declines_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let creds = dir.path().join("credentials.json");
        let consent_file = dir.path().join("consent.json");
        let make_app = || {
            let settings = Settings::from_lookup(
                |name| match name {
                    "SPINE_CREDENTIALS_FILE" => Some(creds.display().to_string()),
                    "SPINE_BASE_URL" => Some("http://127.0.0.1:9".into()),
                    "SPINE_API_KEY" => Some("mock-key".into()),
                    _ => None,
                },
                None,
            );
            App::new(settings)
        };

        let mut app = make_app();
        assert_eq!(app.screen, Screen::Consent(ConsentState::default()));
        assert!(!app.declined_consent);
        assert!(!app.quit);

        // Esc, Tab, g, /, Enter while unchecked cannot bypass Screen::Consent.
        for code in [
            KeyCode::Esc,
            KeyCode::Tab,
            KeyCode::BackTab,
            KeyCode::Char('g'),
            KeyCode::Char('/'),
            KeyCode::Char('a'),
            KeyCode::Enter,
        ] {
            app.key(press(code));
            assert!(
                matches!(app.screen, Screen::Consent(_)),
                "key {code:?} bypassed consent screen"
            );
            assert!(!app.quit);
        }
        assert!(matches!(
            &app.screen,
            Screen::Consent(ConsentState {
                checked: false,
                error: Some(_)
            })
        ));
        assert!(!consent_file.exists());

        // Declining with 'd' exits cleanly with declined_consent = true.
        app.key(press(KeyCode::Char('d')));
        assert!(app.quit);
        assert!(app.declined_consent);
        assert!(!consent_file.exists());

        // Declining with 'q' exits cleanly with declined_consent = true.
        let mut app_q = make_app();
        app_q.key(press(KeyCode::Char('q')));
        assert!(app_q.quit);
        assert!(app_q.declined_consent);
        assert!(!consent_file.exists());

        // Declining with Ctrl+C exits cleanly with declined_consent = true.
        let mut app_ctrlc = make_app();
        app_ctrlc.key(KeyEvent {
            code: KeyCode::Char('c'),
            modifiers: KeyModifiers::CONTROL,
            kind: ratatui::crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        assert!(app_ctrlc.quit);
        assert!(app_ctrlc.declined_consent);
        assert!(!consent_file.exists());
    }

    #[test]
    fn consent_screen_space_and_enter_saves_syncs_and_enters_workspace() {
        use std::sync::{Arc, Mutex};
        use std::time::Duration;
        use tiny_http::{Header, Response, Server};

        let server = Arc::new(Server::http("127.0.0.1:0").unwrap());
        let port = server.server_addr().to_ip().unwrap().port();
        let base_url = format!("http://127.0.0.1:{port}");
        let seen = Arc::new(Mutex::new(Vec::<(String, String, String)>::new()));

        let srv = server.clone();
        let seen_c = seen.clone();
        let worker = std::thread::spawn(move || {
            for mut req in srv.incoming_requests() {
                let mut body = String::new();
                let _ = req.as_reader().read_to_string(&mut body);
                let method = req.method().as_str().to_string();
                let url = req.url().to_string();
                seen_c
                    .lock()
                    .unwrap()
                    .push((method.clone(), url.clone(), body.clone()));
                let reply = match (method.as_str(), url.as_str()) {
                    ("POST", "/v1/auth/legal/accept") => serde_json::json!({
                        "legal_accepted_version": consent::LEGAL_POLICY_VERSION,
                        "legal_accepted_at": "2026-12-19T08:00:00Z",
                        "required_legal_version": consent::LEGAL_POLICY_VERSION,
                    }),
                    ("GET", "/v1/auth/whoami") => serde_json::json!({
                        "email": "ada@example.com", "user_id": "u", "org_id": "o", "org_name": "Lab"
                    }),
                    ("GET", "/v1/billing/balance") => serde_json::json!({"balance_micros": 0}),
                    ("GET", "/v1/projects") => serde_json::json!({"projects": []}),
                    ("GET", "/v1/experiences") => serde_json::json!({"experiences": []}),
                    ("GET", u) if u.starts_with("/v1/usage/tokens") => serde_json::json!({
                        "organization_id": "o", "window_days": 14, "totals": {}, "daily": [], "by_experience": []
                    }),
                    _ => serde_json::json!({}),
                };
                let mut resp = Response::from_string(reply.to_string()).with_status_code(200);
                resp.add_header(Header::from_bytes("Content-Type", "application/json").unwrap());
                let _ = req.respond(resp);
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let creds = dir.path().join("credentials.json");
        let consent_file = dir.path().join("consent.json");
        let settings = Settings::from_lookup(
            |name| match name {
                "SPINE_CREDENTIALS_FILE" => Some(creds.display().to_string()),
                "SPINE_BASE_URL" => Some(base_url.clone()),
                "SPINE_API_KEY" => Some("mock-key-tui".into()),
                "SPINE_NO_AUTO_UPDATE" => Some("1".into()),
                _ => None,
            },
            None,
        );

        let mut app = App::new(settings);
        assert!(matches!(app.screen, Screen::Consent(_)));
        // No workspace/profile requests are sent before acceptance.
        std::thread::sleep(Duration::from_millis(40));
        assert!(seen.lock().unwrap().is_empty());

        // Toggle checkbox with Space, then accept with Enter.
        app.key(press(KeyCode::Char(' ')));
        assert_eq!(
            app.screen,
            Screen::Consent(ConsentState {
                checked: true,
                error: None
            })
        );
        app.key(press(KeyCode::Enter));
        assert!(matches!(app.screen, Screen::Workspace(_)));
        assert!(!app.declined_consent);
        assert!(consent_file.is_file());

        let stored: Value =
            serde_json::from_str(&std::fs::read_to_string(&consent_file).unwrap()).unwrap();
        assert_eq!(stored["accepted_version"], consent::LEGAL_POLICY_VERSION);

        // Wait for background POST /v1/auth/legal/accept and workspace load.
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_accept = false;
        while Instant::now() < deadline {
            app.pump();
            if seen.lock().unwrap().iter().any(|(m, u, b)| {
                m == "POST"
                    && u == "/v1/auth/legal/accept"
                    && b.contains("\"surface\":\"tui\"")
                    && b.contains(consent::LEGAL_POLICY_VERSION)
            }) {
                saw_accept = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(saw_accept, "expected POST /v1/auth/legal/accept for tui");

        app.shutdown();
        server.unblock();
        let _ = worker.join();
    }
}
