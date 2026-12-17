//! The state of the screen and what each key does to it. Nothing here draws; `view` does.

use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::Value;

use super::github::{ConnectFlow, GithubAction, GithubState};
use super::jobs::{self, GithubMsg, Handle, Msg, Profile};
use super::lists::{self, Kind, Table};
use super::palette::{self, Action, Command, Page};
use super::watch::{WatchAction, WatchState};
use crate::commands::auth::{api_key_name, machine_name};
use crate::config::Settings;

pub const DOCS_URL: &str = "https://cookbook.mythein.com";

/// The first words `spine` itself understands, so a line without a slash can run as one.
const SPINE_WORDS: &[&str] = &[
    "auth",
    "billing",
    "checkpoint",
    "session",
    "task",
    "run",
    "model",
    "github",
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
    /// A run being followed, with the last state of it seen.
    Follow {
        job: u64,
        run_id: String,
        run: Option<Value>,
        ended: bool,
        error: Option<String>,
    },
    /// The commands and the keys.
    Help,
    /// Tasks, runs or models, drawn as a list.
    Table(Table),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Screen {
    SignIn(SignIn),
    Home,
    Watch(Box<WatchState>),
    Github(Box<GithubState>),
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
        "Sign in with Mythein",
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
    pub key: Option<String>,
    pub running: Option<Running>,
    github_connect_handle: Option<(u64, Handle)>,
    pub pending: Option<Pending>,
    /// The width the transcript is drawn at; the event loop keeps it current.
    pub width: u16,
    pub cwd: String,
    pub version: &'static str,
    pub born: Instant,
    pub quit: bool,
    next_job: u64,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl App {
    pub fn new(settings: Settings) -> Self {
        let (tx, rx) = mpsc::channel();
        let key = settings
            .resolve_credential()
            .ok()
            .flatten()
            .map(|credential| credential.key);
        let screen = if key.is_some() {
            Screen::Home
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
            key,
            running: None,
            github_connect_handle: None,
            pending: None,
            width: 80,
            cwd: current_dir(),
            version: env!("CARGO_PKG_VERSION"),
            born: Instant::now(),
            quit: false,
            next_job: 0,
            tx,
            rx,
        };
        app.refresh_profile();
        app
    }

    fn refresh_profile(&mut self) {
        if let Some(key) = &self.key {
            jobs::profile(self.settings.clone(), key.clone(), self.tx.clone());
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
            }
            Msg::Profile(Err(error)) => self.profile_error = Some(error),
            Msg::SignedIn(Ok(signed)) => {
                self.key = self
                    .settings
                    .resolve_credential()
                    .ok()
                    .flatten()
                    .map(|credential| credential.key);
                self.secret.clear();
                self.screen = Screen::Home;
                self.items.push(Item::Line(
                    Tone::Done,
                    format!(
                        "Signed in as {}. This machine now uses the key '{}'.",
                        signed.email, signed.key_name
                    ),
                ));
                self.profile = None;
                self.refresh_profile();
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
                    running.stderr_items.push(self.items.len());
                    self.items.push(Item::Line(Tone::Note, text));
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
                    if self.key.is_none() {
                        self.profile = None;
                        self.screen = Screen::SignIn(SignIn {
                            choice: 0,
                            stage: Stage::Choose,
                        });
                    }
                }
            }
            Msg::Run { job, run } => {
                let clean = crate::commands::run::sanitize_run(&run);
                if let Some(Item::Follow { run: seen, .. }) = self.follow_item(job) {
                    *seen = Some(clean.clone());
                }
                if let Screen::Watch(state) = &mut self.screen {
                    if state.job == job {
                        state.update_run(clean);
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
                Ok(run) => {
                    let clean = crate::commands::run::sanitize_run(&run);
                    if let Some(Item::Follow { run: seen, .. }) = self.follow_item(job) {
                        *seen = Some(clean.clone());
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
            Msg::Github(gh_msg) => match *gh_msg {
                GithubMsg::Loaded { result, notice } => {
                    let ok = result.is_ok();
                    if let Screen::Github(state) = &mut self.screen {
                        match result {
                            Ok((status, repos)) => state.apply_loaded(
                                status,
                                repos,
                                notice.map(|msg| (Tone::Done, msg)),
                            ),
                            Err(err) => state.apply_error(err),
                        }
                    }
                    if ok {
                        self.refresh_profile();
                    }
                }
                GithubMsg::ConnectStarted {
                    job,
                    install_url,
                    opened,
                } => {
                    if let Screen::Github(state) = &mut self.screen {
                        state.apply_connect_started(job, install_url, opened);
                    }
                }
                GithubMsg::ConnectFinished { job, result } => {
                    if self
                        .github_connect_handle
                        .as_ref()
                        .is_some_and(|(id, _)| *id == job)
                    {
                        self.github_connect_handle = None;
                    }
                    let ok = result.is_ok();
                    if let Screen::Github(state) = &mut self.screen {
                        state.apply_connect_finished(job, result);
                    }
                    if ok {
                        self.refresh_profile();
                    }
                }
                GithubMsg::SelectionSaved(result) => {
                    let ok = result.is_ok();
                    if let Screen::Github(state) = &mut self.screen {
                        state.apply_selection_saved(result);
                    }
                    if ok {
                        self.refresh_profile();
                    }
                }
            },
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
            Screen::Watch(_) => {}
            Screen::Github(state) => state.paste(text),
        }
    }

    pub fn key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('q') {
            self.quit = true;
            return;
        }
        if let Screen::Watch(state) = &mut self.screen {
            let action = state.handle_key(key);
            let job = state.job;
            let run_id = state.run_id.clone();
            match action {
                WatchAction::None => {}
                WatchAction::Quit => self.quit = true,
                WatchAction::Detach => self.detach_watch(job),
                WatchAction::RequestCancel => {
                    if let Some(key) = self.key.clone() {
                        jobs::cancel_run(self.settings.clone(), key, run_id, job, self.tx.clone());
                    }
                }
            }
            return;
        }
        if let Screen::Github(state) = &mut self.screen {
            let action = state.handle_key(key);
            self.apply_github_action(action);
            return;
        }
        match self.screen.clone() {
            Screen::SignIn(sign_in) => self.sign_in_key(sign_in, key, ctrl),
            Screen::Home => self.home_key(key, ctrl),
            Screen::Watch(_) | Screen::Github(_) => {}
        }
    }

    fn apply_github_action(&mut self, action: GithubAction) {
        match action {
            GithubAction::None => {}
            GithubAction::Quit => self.quit = true,
            GithubAction::Close => {
                if let Some((_, handle)) = self.github_connect_handle.take() {
                    handle.stop();
                }
                self.screen = Screen::Home;
                self.refresh_profile();
            }
            GithubAction::StartConnect => {
                let Some(key) = self.key.clone() else { return };
                if let Some((_, prev)) = self.github_connect_handle.take() {
                    prev.stop();
                }
                let job = self.job();
                let handle = jobs::github_connect(self.settings.clone(), key, job, self.tx.clone());
                self.github_connect_handle = Some((job, handle));
                if let Screen::Github(state) = &mut self.screen {
                    state.connecting = Some(ConnectFlow {
                        job,
                        install_url: None,
                        opened: false,
                        started: Instant::now(),
                    });
                    state.notice = Some((Tone::Note, "Starting GitHub connection…".into()));
                }
            }
            GithubAction::CancelConnect(job) => {
                if let Some((id, handle)) = self.github_connect_handle.take() {
                    if id == job {
                        handle.stop();
                    } else {
                        self.github_connect_handle = Some((id, handle));
                    }
                }
            }
            GithubAction::SwitchOrg(installation_id) => {
                if let Some(key) = self.key.clone() {
                    jobs::github_switch_org(
                        self.settings.clone(),
                        key,
                        installation_id,
                        self.tx.clone(),
                    );
                }
            }
            GithubAction::SyncRepos(installation_id) => {
                if let Some(key) = self.key.clone() {
                    jobs::github_sync(self.settings.clone(), key, installation_id, self.tx.clone());
                }
            }
            GithubAction::SaveSelection {
                installation_id,
                repo_ids,
            } => {
                if let Some(key) = self.key.clone() {
                    jobs::github_save_selection(
                        self.settings.clone(),
                        key,
                        installation_id,
                        repo_ids,
                        self.tx.clone(),
                    );
                }
            }
            GithubAction::OpenManage(url) => {
                let opened = jobs::open(&url);
                if let Screen::Github(state) = &mut self.screen {
                    let msg = if opened {
                        format!("Opened GitHub App settings: {url}")
                    } else {
                        format!("Manage GitHub App settings: {url}")
                    };
                    state.notice = Some((Tone::Note, msg));
                }
            }
            GithubAction::Disconnect(installation_id) => {
                if let Some(key) = self.key.clone() {
                    jobs::github_disconnect(
                        self.settings.clone(),
                        key,
                        installation_id,
                        self.tx.clone(),
                    );
                }
            }
        }
    }

    fn detach_watch(&mut self, job: u64) {
        if let Some(running) = self.running.take_if(|running| running.job == job) {
            running.handle.stop();
        }
        if let Some(Item::Follow { ended, .. }) = self.follow_item(job) {
            *ended = true;
        }
        self.screen = Screen::Home;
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
                        (jobs::open(&link), link)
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
            Some(word) if SPINE_WORDS.contains(&word) => self.spine(words, false),
            Some(_) => self.say(
                Tone::Error,
                "Not a command. Type / for the commands, or a spine command such as task list.",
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
            Action::Watch => self.follow(rest[0].clone()),
            Action::Github => self.open_github(),
            Action::Open(page) => {
                let url = match page {
                    Page::Console => format!("{}/platform", self.settings.console_url),
                    Page::Docs => DOCS_URL.to_string(),
                };
                if jobs::open(&url) {
                    self.say(Tone::Note, format!("Opened {url}"));
                } else {
                    self.say(Tone::Note, format!("Open {url}"));
                }
            }
            Action::Login => {
                if self.signed_in() {
                    let who = self
                        .profile
                        .as_ref()
                        .map(|p| format!(" as {}", p.email))
                        .unwrap_or_default();
                    self.say(
                        Tone::Note,
                        format!("Already signed in{who}. /logout first to use another key."),
                    );
                } else {
                    self.go_sign_in();
                }
            }
            Action::Logout => self.spine(vec!["auth".into(), "logout".into()], true),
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

    fn follow(&mut self, run_id: String) {
        if self.busy() {
            return;
        }
        let Some(key) = self.key.clone() else { return };
        let job = self.job();
        let handle = jobs::follow(
            self.settings.clone(),
            key,
            run_id.clone(),
            job,
            self.tx.clone(),
        );
        self.items.push(Item::Follow {
            job,
            run_id: run_id.clone(),
            run: None,
            ended: false,
            error: None,
        });
        self.running = Some(Running {
            job,
            label: format!("following {run_id}"),
            since: Instant::now(),
            handle,
            logout: false,
            list: None,
            printed: Vec::new(),
            words: Vec::new(),
            asked: None,
            stderr_items: Vec::new(),
        });
        self.screen = Screen::Watch(Box::new(WatchState::new(job, run_id, false)));
    }

    fn open_github(&mut self) {
        let Some(key) = self.key.clone() else { return };
        self.screen = Screen::Github(Box::new(GithubState::new()));
        jobs::github_load(self.settings.clone(), key, self.tx.clone());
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
        if let Some((_, handle)) = self.github_connect_handle.take() {
            handle.stop();
        }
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
                _ => None,
            },
            None,
        );
        std::mem::forget(dir);
        App::new(settings)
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
            question_in("Delete 3 checkpoint(s)? [y/N]:"),
            Some("Delete 3 checkpoint(s)?".into())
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
        typed(&mut app, "/tasks");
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
            run_id: "r".into(),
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
    fn watch_screen_opens_syncs_metrics_and_detaches_to_home() {
        let mut app = signed_out();
        app.key(press(KeyCode::Esc));
        app.key = Some("mock-key".into());
        app.items.push(Item::Follow {
            job: 9,
            run_id: "run-7c41".into(),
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
        assert_eq!(state.metrics.as_ref().unwrap().iteration, Some(48));
        assert!(!state.run.as_ref().unwrap().to_string().contains("private"));

        // Press q to detach cleanly back to Home.
        app.key(press(KeyCode::Char('q')));
        assert_eq!(app.screen, Screen::Home);
        assert!(app.running.is_none());
        let Some(Item::Follow {
            ended,
            run: Some(saved),
            ..
        }) = app.follow_item(9)
        else {
            panic!("expected Follow summary in Home transcript");
        };
        assert!(*ended);
        assert_eq!(saved["metrics"]["iteration"], 48);

        let lines =
            super::super::view::transcript_lines(&app, 100, &super::super::theme::Theme::indexed());
        let joined: String = lines.iter().map(|l| format!("{l}\n")).collect();
        assert!(
            joined.contains("best -818.4 (+93.6 vs base)"),
            "expected compact metrics summary in Home transcript:\n{joined}"
        );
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
    fn github_tui_screen_loads_toggles_switches_syncs_and_connects_over_http() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc, Mutex,
        };
        use std::time::Duration;
        use tiny_http::{Header, Response, Server};

        let server = Arc::new(Server::http("127.0.0.1:0").unwrap());
        let port = server.server_addr().to_ip().unwrap().port();
        let base_url = format!("http://127.0.0.1:{port}");
        let active_id = Arc::new(Mutex::new(1001u64));
        let selected_1001 = Arc::new(Mutex::new(vec![101u64]));
        let poll_count = Arc::new(AtomicUsize::new(0));

        let srv = server.clone();
        let act = active_id.clone();
        let sel = selected_1001.clone();
        let polls = poll_count.clone();
        let worker = std::thread::spawn(move || {
            for mut req in srv.incoming_requests() {
                let mut body = String::new();
                let _ = req.as_reader().read_to_string(&mut body);
                let url = req.url().to_string();
                let method = req.method().as_str().to_string();
                let cur_active = *act.lock().unwrap();
                let cur_sel = sel.lock().unwrap().clone();
                let inst_1001 = serde_json::json!({
                    "installation_id": 1001, "account_id": 5001, "account_login": "warpdotdev",
                    "account_type": "Organization", "account_avatar_url": null,
                    "manage_url": "https://github.com/organizations/warpdotdev/settings/installations/1001",
                    "repository_selection": "selected", "permissions": {}, "suspended_at": null,
                    "is_active": cur_active == 1001, "repo_count": 2,
                    "selected_repo_count": cur_sel.len(),
                    "created_at": "2026-12-17T10:00:00Z", "updated_at": "2026-12-17T10:00:00Z"
                });
                let inst_2002 = serde_json::json!({
                    "installation_id": 2002, "account_id": 5002, "account_login": "mythein",
                    "account_type": "Organization", "account_avatar_url": null,
                    "manage_url": "https://github.com/organizations/mythein/settings/installations/2002",
                    "repository_selection": "all", "permissions": {}, "suspended_at": null,
                    "is_active": cur_active == 2002, "repo_count": 1, "selected_repo_count": 0,
                    "created_at": "2026-12-17T09:00:00Z", "updated_at": "2026-12-17T09:00:00Z"
                });
                let repos_1001 = vec![
                    serde_json::json!({
                        "repo_id": 101, "installation_id": 1001, "full_name": "warpdotdev/docs",
                        "name": "docs", "owner_login": "warpdotdev", "default_branch": "main",
                        "private": false, "archived": false, "html_url": "https://github.com/warpdotdev/docs",
                        "is_selected": cur_sel.contains(&101), "synced_at": "2026-12-17T10:00:00Z"
                    }),
                    serde_json::json!({
                        "repo_id": 102, "installation_id": 1001, "full_name": "warpdotdev/docs-internal",
                        "name": "docs-internal", "owner_login": "warpdotdev", "default_branch": "main",
                        "private": true, "archived": false, "html_url": "https://github.com/warpdotdev/docs-internal",
                        "is_selected": cur_sel.contains(&102), "synced_at": "2026-12-17T10:00:00Z"
                    }),
                ];
                let repos_2002 = vec![serde_json::json!({
                    "repo_id": 201, "installation_id": 2002, "full_name": "mythein/spine",
                    "name": "spine", "owner_login": "mythein", "default_branch": "main",
                    "private": false, "archived": false, "html_url": "https://github.com/mythein/spine",
                    "is_selected": false, "synced_at": "2026-12-17T09:00:00Z"
                })];
                let reply = match (method.as_str(), url.as_str()) {
                    ("GET", "/v1/auth/whoami") => serde_json::json!({
                        "email": "ada@example.com", "user_id": "u", "org_id": "o", "org_name": "Lab"
                    }),
                    ("GET", "/v1/billing/balance") => serde_json::json!({"balance_micros": 0}),
                    ("GET", "/v1/tasks") => serde_json::json!({"tasks": []}),
                    ("GET", "/v1/runs") => serde_json::json!({"runs": [], "training_open": true}),
                    ("GET", "/v1/models") => serde_json::json!({"models": []}),
                    ("GET", "/v1/github/status") => serde_json::json!({
                        "configured": true, "connected": true, "app_slug": "mythein",
                        "bot_login": "mythein[bot]", "bot_id": 370317400,
                        "bot_email": "370317400+mythein[bot]@users.noreply.github.com",
                        "coauthor_trailer": "Co-authored-by: mythein[bot] <370317400+mythein[bot]@users.noreply.github.com>",
                        "install_url": "https://github.com/apps/mythein/installations/new",
                        "installations": [inst_1001, inst_2002],
                        "active_installation_id": cur_active,
                        "selected_repo_count": if cur_active == 1001 { cur_sel.len() } else { 0 },
                        "selected_repos": []
                    }),
                    ("GET", u) if u.starts_with("/v1/github/repos") => {
                        let use_2002 = u.contains("2002") || cur_active == 2002;
                        if use_2002 {
                            serde_json::json!({
                                "installation": inst_2002,
                                "manage_url": "https://github.com/organizations/mythein/settings/installations/2002",
                                "repos": repos_2002, "total_count": 1, "selected_count": 0
                            })
                        } else {
                            serde_json::json!({
                                "installation": inst_1001,
                                "manage_url": "https://github.com/organizations/warpdotdev/settings/installations/1001",
                                "repos": repos_1001, "total_count": 2, "selected_count": cur_sel.len()
                            })
                        }
                    }
                    ("PUT", "/v1/github/repos/selection") => {
                        let parsed: Value = serde_json::from_str(&body).unwrap();
                        let ids: Vec<u64> = parsed["repo_ids"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .filter_map(Value::as_u64)
                            .collect();
                        *sel.lock().unwrap() = ids.clone();
                        serde_json::json!({
                            "installation": inst_1001,
                            "selected_repo_ids": ids,
                            "selected_repos": [],
                            "selected_count": ids.len()
                        })
                    }
                    ("PATCH", "/v1/github/installations/2002") => {
                        *act.lock().unwrap() = 2002;
                        serde_json::json!({"installation": inst_2002, "active_installation_id": 2002})
                    }
                    ("POST", "/v1/github/connect") => serde_json::json!({
                        "state": "tui-state-1234567890",
                        "install_url": "https://github.com/apps/mythein/installations/new?state=tui-state-1234567890",
                        "expires_at": "2026-12-17T12:00:00Z"
                    }),
                    ("GET", "/v1/github/connect/tui-state-1234567890") => {
                        if polls.fetch_add(1, Ordering::SeqCst) == 0 {
                            serde_json::json!({"status": "pending", "source": "tui"})
                        } else {
                            serde_json::json!({"status": "completed", "source": "tui", "installation": inst_2002})
                        }
                    }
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
                _ => None,
            },
            None,
        );
        let mut app = App::new(settings);
        app.run_line("/github");
        assert!(matches!(app.screen, Screen::Github(_)));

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

        // 1. Loaded active org warpdotdev with 2 repos.
        wait_until(
            &mut app,
            &|a| matches!(&a.screen, Screen::Github(s) if !s.loading && s.repos.len() == 2),
        );

        // 2. Move down to docs-internal and toggle Space -> saves [101, 102] to server.
        app.key(press(KeyCode::Down));
        app.key(press(KeyCode::Char(' ')));
        wait_until(
            &mut app,
            &|a| matches!(&a.screen, Screen::Github(s) if !s.saving),
        );
        assert_eq!(*selected_1001.lock().unwrap(), vec![101, 102]);

        // 3. Switch org to mythein via 'o' -> Down -> Enter.
        app.key(press(KeyCode::Char('o')));
        app.key(press(KeyCode::Down));
        app.key(press(KeyCode::Enter));
        wait_until(
            &mut app,
            &|a| matches!(&a.screen, Screen::Github(s) if !s.loading && s.active_installation().is_some_and(|i| i.account_login == "mythein")),
        );

        // 4. Trigger non-blocking connect flow ('c') -> polls pending then completes without freezing.
        app.key(press(KeyCode::Char('c')));
        wait_until(
            &mut app,
            &|a| matches!(&a.screen, Screen::Github(s) if s.connecting.is_none() && s.notice.as_ref().is_some_and(|(t, _)| *t == Tone::Done)),
        );

        // 5. Close back to Home with 'q'.
        app.key(press(KeyCode::Char('q')));
        assert_eq!(app.screen, Screen::Home);

        app.shutdown();
        server.unblock();
        let _ = worker.join();
    }
}
