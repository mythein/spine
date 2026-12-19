//! Shared by the integration tests: the mock server and a sandboxed way to
//! run the built `spine` binary.

#![allow(dead_code)]

pub mod mock;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use mock::MockServer;

pub struct Outcome {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Outcome {
    #[track_caller]
    pub fn success(self) -> Self {
        assert_eq!(
            self.code, 0,
            "expected success\nstdout: {}\nstderr: {}",
            self.stdout, self.stderr
        );
        self
    }

    #[track_caller]
    pub fn failure(self, code: i32) -> Self {
        assert_eq!(
            self.code, code,
            "expected exit code {code}\nstdout: {}\nstderr: {}",
            self.stdout, self.stderr
        );
        self
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.stdout)
            .unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {}", self.stdout))
    }
}

/// A mock server plus a temporary home directory. The binary runs with a
/// cleared environment, so nothing of the developer's own setup (a real
/// `SPINE_API_KEY`, the real `~/.spine`) can leak into a test.
pub struct Sandbox {
    pub server: MockServer,
    pub home: tempfile::TempDir,
    extra_env: Vec<(String, String)>,
}

impl Sandbox {
    /// A sandbox with `SPINE_ACCEPT_TERMS=2026-12-19` pre-set for tests that
    /// exercise non-consent commands. Use `Sandbox::unaccepted()` to test the
    /// mandatory legal consent gate.
    pub fn new() -> Self {
        Self::unaccepted().env("SPINE_ACCEPT_TERMS", "2026-12-19")
    }

    /// A clean sandbox with no legal consent accepted yet.
    pub fn unaccepted() -> Self {
        Self {
            server: MockServer::start(),
            home: tempfile::tempdir().expect("a temporary directory"),
            extra_env: Vec::new(),
        }
    }

    /// A sandbox whose credentials file already holds the mock's valid key.
    pub fn logged_in() -> Self {
        let sandbox = Self::new();
        sandbox
            .run_with_input(&["auth", "login"], &format!("{}\n", mock::VALID_KEY))
            .success();
        sandbox
    }

    pub fn env(mut self, name: &str, value: &str) -> Self {
        self.extra_env.push((name.to_string(), value.to_string()));
        self
    }

    pub fn credentials_file(&self) -> PathBuf {
        self.home.path().join(".spine").join("credentials.json")
    }

    pub fn consent_file(&self) -> PathBuf {
        self.home.path().join(".spine").join("consent.json")
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.home.path().join(relative)
    }

    pub fn run(&self, arguments: &[&str]) -> Outcome {
        self.run_with_input(arguments, "")
    }

    pub fn run_with_input(&self, arguments: &[&str], input: &str) -> Outcome {
        let mut command = Command::new(env!("CARGO_BIN_EXE_spine"));
        command
            .args(arguments)
            .current_dir(self.home.path())
            .env_clear()
            .env("HOME", self.home.path())
            .env("USERPROFILE", self.home.path())
            .env("SPINE_BASE_URL", &self.server.url)
            .env("SPINE_POLL_INTERVAL_MS", "5")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (name, value) in &self.extra_env {
            command.env(name, value);
        }
        let mut child = command.spawn().expect("the spine binary starts");
        child
            .stdin
            .take()
            .expect("stdin is piped")
            .write_all(input.as_bytes())
            .expect("the input is written");
        let output = child.wait_with_output().expect("the spine binary exits");
        Outcome {
            code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }
}

pub fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}
