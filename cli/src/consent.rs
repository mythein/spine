//! Mandatory Terms of Use & Privacy Policy consent persistence, CLI gate, and
//! best-effort backend synchronization.
//!
//! Local consent is stored atomically with mode `0600` at `<state_dir>/consent.json`
//! (default `~/.spine/consent.json`, following `SPINE_CREDENTIALS_FILE`'s parent dir).

use std::fs;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::json;
use time::OffsetDateTime;

use crate::cli::{AuthCommand, Command};
use crate::config::{Settings, ENV_ACCEPT_TERMS, ENV_CREDENTIALS_FILE};
use crate::error::{CliError, Result, EXIT_FAILURE};
use crate::http::ApiClient;
use crate::output::note;
use crate::timeutil::to_rfc3339_seconds;

/// Current required legal policy version.
pub const LEGAL_POLICY_VERSION: &str = "2026-12-19";

/// Plain-language refusal message printed when consent is declined.
pub const DECLINED_MESSAGE: &str =
    "Terms not accepted. You must accept the Cerebellar Terms of Use and Privacy Policy to continue.";

pub const CONSENT_HEADING: &str = "Terms of Use & Privacy Policy";
pub const CONSENT_CHECKBOX_LABEL: &str =
    "I have read and agree to the Terms of Use and Privacy Policy.";

pub const DISCLOSURES: [(&str, &str); 3] = [
    (
        "Data collection",
        "We collect account, workspace, prompt, experience, output, and usage data when you use Spine.",
    ),
    (
        "Third-party AI providers",
        "We share relevant data with third-party AI providers — such as Gemini by Google, Claude by Anthropic, and Codex by OpenAI — to process, evaluate, and serve your requests.",
    ),
    (
        "Product improvement",
        "We use collected data to operate, debug, evaluate, and improve Cerebellar products and services.",
    ),
];

const CONSENT_FILE_NAME: &str = "consent.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsentRecord {
    pub accepted_version: String,
    pub accepted_at: String,
}

/// Returns whether a CLI subcommand requires legal consent before running.
/// `--help` and `--version` exit during argument parsing before this is reached.
pub fn command_requires_consent(command: &Command) -> bool {
    !matches!(
        command,
        Command::Auth(AuthCommand::Logout { .. }) | Command::Update { .. } | Command::Version
    )
}

/// Path to `<state_dir>/consent.json`.
pub fn consent_path(settings: &Settings) -> Result<PathBuf> {
    settings
        .state_dir()
        .map(|dir| dir.join(CONSENT_FILE_NAME))
        .ok_or_else(|| {
            CliError::with_details(
                "Cannot locate the Spine state directory for consent.json",
                format!("No home directory was found. Set {ENV_CREDENTIALS_FILE} to a file path."),
            )
        })
}

/// Load the stored consent record, or `None` if missing or unreadable/corrupt.
/// Fails closed so corrupt files require explicit re-acceptance.
pub fn load(settings: &Settings) -> Option<ConsentRecord> {
    let path = consent_path(settings).ok()?;
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str::<ConsentRecord>(&raw).ok()
}

/// Returns true only when local `consent.json` matches `LEGAL_POLICY_VERSION`.
pub fn is_accepted(settings: &Settings) -> bool {
    load(settings).is_some_and(|record| record.accepted_version == LEGAL_POLICY_VERSION)
}

/// Returns true when `SPINE_ACCEPT_TERMS` explicitly equals `LEGAL_POLICY_VERSION`.
pub fn env_accepts_current(settings: &Settings) -> bool {
    settings
        .accept_terms_env
        .as_deref()
        .is_some_and(|value| value == LEGAL_POLICY_VERSION)
}

/// Persist acceptance of `LEGAL_POLICY_VERSION` atomically with mode `0600`.
pub fn record_acceptance(settings: &Settings) -> Result<ConsentRecord> {
    let path = consent_path(settings)?;
    let record = ConsentRecord {
        accepted_version: LEGAL_POLICY_VERSION.to_string(),
        accepted_at: to_rfc3339_seconds(OffsetDateTime::now_utc()),
    };
    write_record(&path, &record).map_err(|e| {
        CliError::with_details(
            "Could not write the consent file",
            format!("{}: {e}", path.display()),
        )
    })?;
    Ok(record)
}

fn write_record(path: &Path, record: &ConsentRecord) -> io::Result<()> {
    let directory = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    if !directory.is_dir() {
        create_private_dir(directory)?;
    }
    let mut payload = serde_json::to_string_pretty(record).map_err(io::Error::other)?;
    payload.push('\n');

    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| CONSENT_FILE_NAME.to_string());
    let mut temporary = tempfile::Builder::new()
        .prefix(&format!(".{file_name}."))
        .tempfile_in(directory)?;
    temporary.write_all(payload.as_bytes())?;
    temporary.as_file().sync_all()?;
    restrict_to_owner(temporary.path())?;
    temporary.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(unix)]
fn create_private_dir(directory: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    fs::set_permissions(directory, fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn create_private_dir(directory: &Path) -> io::Result<()> {
    fs::create_dir_all(directory)
}

#[cfg(unix)]
fn restrict_to_owner(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn restrict_to_owner(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Best-effort sync of legal acceptance to `POST /v1/auth/legal/accept` using
/// whatever credential is currently available. Tolerates 404/offline/errors.
pub fn sync_backend_best_effort(settings: &Settings, surface: &str) {
    if let Ok(Some(cred)) = settings.resolve_credential() {
        sync_backend_with_key(settings, &cred.key, surface);
    }
}

/// Best-effort sync of legal acceptance with an explicit API key.
/// Never fails or blocks local acceptance on 404/offline/server errors.
pub fn sync_backend_with_key(settings: &Settings, api_key: &str, surface: &str) {
    let Ok(client) = ApiClient::new(&settings.base_url, api_key) else {
        return;
    };
    let _ = client.send_json(
        "POST",
        &["v1", "auth", "legal", "accept"],
        Some(&json!({
            "version": LEGAL_POLICY_VERSION,
            "surface": surface,
        })),
    );
}

/// Enforce mandatory legal consent before running any gated CLI command.
pub fn ensure_cli_consent(settings: &Settings, accept_terms_flag: bool) -> Result<()> {
    if is_accepted(settings) {
        return Ok(());
    }
    if accept_terms_flag || env_accepts_current(settings) {
        record_acceptance(settings)?;
        sync_backend_best_effort(settings, "cli");
        return Ok(());
    }

    let interactive = io::stdin().is_terminal() && io::stderr().is_terminal();
    if !interactive {
        note(non_interactive_refusal_message(settings));
        return Err(CliError {
            message: String::new(),
            details: None,
            exit_code: EXIT_FAILURE,
        });
    }

    let stdin = io::stdin();
    let mut stderr = io::stderr();
    let accepted = prompt_cli_consent(settings, &mut stdin.lock(), &mut stderr)?;
    if !accepted {
        note(DECLINED_MESSAGE);
        return Err(CliError {
            message: String::new(),
            details: None,
            exit_code: EXIT_FAILURE,
        });
    }

    record_acceptance(settings)?;
    sync_backend_best_effort(settings, "cli");
    Ok(())
}

fn non_interactive_refusal_message(settings: &Settings) -> String {
    format!(
        "{DECLINED_MESSAGE}\n\n\
         Before using Spine, review the Terms of Use and Privacy Policy (v{LEGAL_POLICY_VERSION}):\n\
           Terms of Use:   {}\n\
           Privacy Policy: {}\n\n\
         To accept:\n\
           - Run this command in an interactive terminal and confirm the prompt, or\n\
           - Pass --accept-terms, or\n\
           - Set {ENV_ACCEPT_TERMS}={LEGAL_POLICY_VERSION}",
        settings.terms_url(),
        settings.privacy_url(),
    )
}

/// Display the 3 disclosures and prompt `Accept Terms of Use and Privacy Policy? [y/N]: `.
/// Defaults to No: only `y` or `yes` (case-insensitive) returns `Ok(true)`.
pub fn prompt_cli_consent(
    settings: &Settings,
    reader: &mut impl BufRead,
    writer: &mut impl Write,
) -> Result<bool> {
    let _ = writeln!(writer, "{CONSENT_HEADING} (v{LEGAL_POLICY_VERSION})");
    let _ = writeln!(writer);
    for (label, text) in DISCLOSURES {
        let _ = writeln!(writer, "  - {label}: {text}");
    }
    let _ = writeln!(writer);
    let _ = writeln!(writer, "Terms of Use:   {}", settings.terms_url());
    let _ = writeln!(writer, "Privacy Policy: {}", settings.privacy_url());
    let _ = writeln!(writer);
    let _ = write!(writer, "Accept Terms of Use and Privacy Policy? [y/N]: ");
    let _ = writer.flush();

    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) => {
            let _ = writeln!(writer);
            Ok(false)
        }
        Ok(_) => Ok(matches!(
            line.trim().to_ascii_lowercase().as_str(),
            "y" | "yes"
        )),
        Err(e) => Err(CliError::with_details(
            "Could not read your response",
            e.to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::io::Cursor;

    fn test_settings(dir: &Path, vars: &[(&str, &str)]) -> Settings {
        let mut map: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        map.entry(ENV_CREDENTIALS_FILE.to_string())
            .or_insert_with(|| dir.join("credentials.json").display().to_string());
        Settings::from_lookup(|name| map.get(name).cloned(), None)
    }

    #[test]
    fn consent_store_round_trips_and_sets_private_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("state");
        let settings = test_settings(&nested, &[]);
        assert!(!is_accepted(&settings));
        assert!(load(&settings).is_none());

        let record = record_acceptance(&settings).unwrap();
        assert_eq!(record.accepted_version, LEGAL_POLICY_VERSION);
        assert!(record.accepted_at.ends_with('Z'));
        assert!(is_accepted(&settings));

        let path = consent_path(&settings).unwrap();
        assert_eq!(path, nested.join("consent.json"));
        let loaded = load(&settings).unwrap();
        assert_eq!(loaded, record);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file_mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            let dir_mode = fs::metadata(&nested).unwrap().permissions().mode() & 0o777;
            assert_eq!(file_mode, 0o600);
            assert_eq!(dir_mode, 0o700);
        }

        // No leftover temp files.
        let names: Vec<String> = fs::read_dir(&nested)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["consent.json"]);
    }

    #[test]
    fn outdated_or_corrupt_consent_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let settings = test_settings(dir.path(), &[]);
        let path = consent_path(&settings).unwrap();

        fs::write(
            &path,
            r#"{"accepted_version":"2025-01-01","accepted_at":"2025-01-01T00:00:00Z"}"#,
        )
        .unwrap();
        assert!(!is_accepted(&settings));

        fs::write(&path, "{broken json").unwrap();
        assert!(!is_accepted(&settings));
    }

    #[test]
    fn env_accepts_only_exact_current_version() {
        let dir = tempfile::tempdir().unwrap();
        assert!(env_accepts_current(&test_settings(
            dir.path(),
            &[(ENV_ACCEPT_TERMS, LEGAL_POLICY_VERSION)]
        )));
        for wrong in ["", "1", "true", "yes", "2025-01-01"] {
            assert!(
                !env_accepts_current(&test_settings(dir.path(), &[(ENV_ACCEPT_TERMS, wrong)])),
                "unexpectedly accepted {wrong:?}"
            );
        }
    }

    #[test]
    fn interactive_prompt_defaults_to_no_and_accepts_only_y_or_yes() {
        let dir = tempfile::tempdir().unwrap();
        let settings = test_settings(dir.path(), &[]);

        for decline in ["", "\n", "n\n", "no\n", "NO\n", "maybe\n", "yep\n"] {
            let mut reader = Cursor::new(decline.as_bytes());
            let mut out = Vec::new();
            let accepted = prompt_cli_consent(&settings, &mut reader, &mut out).unwrap();
            assert!(!accepted, "should decline for {decline:?}");
            let rendered = String::from_utf8(out).unwrap();
            assert!(rendered.contains("Gemini by Google"));
            assert!(rendered.contains("Claude by Anthropic"));
            assert!(rendered.contains("Codex by OpenAI"));
            assert!(rendered.contains("https://cerebellar.si/terms"));
            assert!(rendered.contains("https://cerebellar.si/privacy"));
            assert!(rendered.contains("Accept Terms of Use and Privacy Policy? [y/N]: "));
        }

        for accept in ["y\n", "Y\n", "yes\n", "YES\n", "  Yes  \n"] {
            let mut reader = Cursor::new(accept.as_bytes());
            let mut out = Vec::new();
            let accepted = prompt_cli_consent(&settings, &mut reader, &mut out).unwrap();
            assert!(accepted, "should accept for {accept:?}");
        }
    }

    #[test]
    fn backend_sync_posts_expected_payload_and_tolerates_errors() {
        use std::sync::{Arc, Mutex};
        use tiny_http::{Header, Response, Server};

        let server = Arc::new(Server::http("127.0.0.1:0").unwrap());
        let port = server.server_addr().to_ip().unwrap().port();
        let base_url = format!("http://127.0.0.1:{port}");
        let seen = Arc::new(Mutex::new(Vec::<(String, String, String)>::new()));

        let srv = server.clone();
        let seen_c = seen.clone();
        let handle = std::thread::spawn(move || {
            for mut req in srv.incoming_requests() {
                let mut body = String::new();
                let _ = req.as_reader().read_to_string(&mut body);
                let method = req.method().as_str().to_string();
                let url = req.url().to_string();
                seen_c.lock().unwrap().push((method, url, body));
                let mut resp = Response::from_string(
                    json!({
                        "legal_accepted_version": LEGAL_POLICY_VERSION,
                        "legal_accepted_at": "2026-12-19T08:00:00Z",
                        "required_legal_version": LEGAL_POLICY_VERSION
                    })
                    .to_string(),
                )
                .with_status_code(200);
                resp.add_header(Header::from_bytes("Content-Type", "application/json").unwrap());
                let _ = req.respond(resp);
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let settings = test_settings(
            dir.path(),
            &[("SPINE_BASE_URL", &base_url), ("SPINE_API_KEY", "test-key")],
        );
        sync_backend_best_effort(&settings, "cli");

        server.unblock();
        let _ = handle.join();

        let recorded = seen.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0, "POST");
        assert_eq!(recorded[0].1, "/v1/auth/legal/accept");
        let parsed: serde_json::Value = serde_json::from_str(&recorded[0].2).unwrap();
        assert_eq!(
            parsed,
            json!({
                "version": LEGAL_POLICY_VERSION,
                "surface": "cli",
            })
        );

        // Offline / unreachable server is tolerated silently.
        let offline = test_settings(
            dir.path(),
            &[
                ("SPINE_BASE_URL", "http://127.0.0.1:9"),
                ("SPINE_API_KEY", "test-key"),
            ],
        );
        sync_backend_best_effort(&offline, "tui");
    }
}
