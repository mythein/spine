//! Self-update engine for the `spine` binary: GitHub release discovery
//! (strictly `v<semver>`, ignoring `desktop-*`, drafts, and prereleases),
//! SHA-256 verification before extraction, atomic in-place binary swap,
//! throttled state cache, and stale-safe lockfile coordination.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use url::{Host, Url};

use crate::cli::Command;
use crate::config::{Settings, ENV_NO_AUTO_UPDATE};
use crate::error::CliError;
use crate::output::Format;

pub const RELEASES_API_URL: &str =
    "https://api.github.com/repos/cerebellar-ai/spine/releases?per_page=30";
pub const AUTO_CHECK_INTERVAL_SECS: u64 = 6 * 60 * 60;
const LOCK_STALE_SECS: u64 = 10 * 60;
const USER_AGENT: &str = concat!("spine-cli/", env!("CARGO_PKG_VERSION"));

const INTERACTIVE_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const INTERACTIVE_CHECK_TIMEOUT: Duration = Duration::from_secs(15);
const INTERACTIVE_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);

const BACKGROUND_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const BACKGROUND_CHECK_TIMEOUT: Duration = Duration::from_secs(5);
const BACKGROUND_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(25);

const MAX_RELEASES_BODY: u64 = 2 * 1024 * 1024;
const MAX_CHECKSUM_BODY: u64 = 16 * 1024;
const MAX_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_UNCOMPRESSED_BYTES: u64 = 128 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;
const VALIDATION_TIMEOUT: Duration = Duration::from_secs(5);

const STATE_FILE_NAME: &str = "update-state.json";
const LOCK_FILE_NAME: &str = "update.lock";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl SemVer {
    /// Parse a strict stable `major.minor.patch` version (no prerelease or metadata).
    pub fn parse(raw: &str) -> Option<Self> {
        let mut parts = raw.split('.');
        let major = parse_component(parts.next()?)?;
        let minor = parse_component(parts.next()?)?;
        let patch = parse_component(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
        })
    }

    /// Parse a strict CLI release tag (`v<major>.<minor>.<patch>`), rejecting
    /// `desktop-*`, bare versions, prereleases (`-rc.1`), and build metadata.
    pub fn parse_release_tag(tag: &str) -> Option<Self> {
        Self::parse(tag.strip_prefix('v')?)
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

fn parse_component(part: &str) -> Option<u64> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if part.len() > 1 && part.starts_with('0') {
        return None;
    }
    part.parse::<u64>().ok()
}

pub fn current_version() -> SemVer {
    SemVer::parse(env!("CARGO_PKG_VERSION")).expect("CARGO_PKG_VERSION is valid semver")
}

/// The published release target triple for this host, or `None` when no binary is published.
pub fn current_target() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        ("linux", "x86_64") => Some("x86_64-unknown-linux-musl"),
        ("linux", "aarch64") => Some("aarch64-unknown-linux-musl"),
        _ => None,
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitHubRelease {
    pub tag_name: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub assets: Vec<GitHubAsset>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitHubAsset {
    pub name: String,
    pub browser_download_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: SemVer,
    pub tag: String,
    pub archive_name: String,
    pub archive_url: String,
    pub checksum_url: String,
}

/// Pick the newest stable `v<semver>` release that publishes both the archive and
/// SHA-256 checksum for `target`, strictly ignoring `desktop-*`, drafts, and prereleases.
pub fn select_latest_release(
    releases: &[GitHubRelease],
    target: &str,
    allow_loopback: bool,
) -> Option<ReleaseInfo> {
    let archive_name = format!("spine-{target}.tar.gz");
    let checksum_name = format!("{archive_name}.sha256");

    releases
        .iter()
        .filter(|release| !release.draft && !release.prerelease)
        .filter_map(|release| {
            let version = SemVer::parse_release_tag(&release.tag_name)?;
            let archive = release.assets.iter().find(|a| a.name == archive_name)?;
            let checksum = release.assets.iter().find(|a| a.name == checksum_name)?;
            validate_transport_url(&archive.browser_download_url, allow_loopback).ok()?;
            validate_transport_url(&checksum.browser_download_url, allow_loopback).ok()?;
            Some(ReleaseInfo {
                version,
                tag: release.tag_name.clone(),
                archive_name: archive_name.clone(),
                archive_url: archive.browser_download_url.clone(),
                checksum_url: checksum.browser_download_url.clone(),
            })
        })
        .max_by_key(|info| info.version)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    UpToDate {
        current: SemVer,
        latest: SemVer,
        target: String,
    },
    Available {
        current: SemVer,
        latest: SemVer,
        target: String,
    },
    Updated {
        from: SemVer,
        to: SemVer,
        target: String,
    },
}

/// Subtle interactive status for the TUI and CLI notices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateBanner {
    /// A newer version was atomically installed onto disk and takes effect on next launch.
    Installed(String),
    /// A newer version is available, but the binary was not replaced automatically.
    Available(String),
}

impl UpdateBanner {
    pub fn cli_notice(&self) -> String {
        match self {
            UpdateBanner::Installed(version) => {
                format!("Updated spine to v{version} (active on next launch).")
            }
            UpdateBanner::Available(version) => {
                format!("Update v{version} available · run 'spine update'")
            }
        }
    }

    pub fn tui_badge(&self) -> String {
        match self {
            UpdateBanner::Installed(version) => format!("v{version} ready on restart"),
            UpdateBanner::Available(version) => format!("v{version} available (/update)"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateState {
    #[serde(default)]
    pub last_checked_unix: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub install_blocked: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl UpdateState {
    pub fn is_fresh(&self, now_unix: u64, interval_secs: u64) -> bool {
        self.last_checked_unix > 0
            && now_unix.saturating_sub(self.last_checked_unix) < interval_secs
    }

    pub fn banner_for(&self, current: SemVer) -> Option<UpdateBanner> {
        if let Some(installed) = self.installed_version.as_deref().and_then(SemVer::parse) {
            if installed > current {
                return Some(UpdateBanner::Installed(installed.to_string()));
            }
        }
        if let Some(latest) = self.latest_version.as_deref().and_then(SemVer::parse) {
            if latest > current && self.install_blocked {
                return Some(UpdateBanner::Available(latest.to_string()));
            }
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    UnsupportedPlatform,
    Offline,
    Timeout,
    RateLimited,
    BadResponse,
    NoMatchingRelease,
    NotWritable(PathBuf),
    Busy,
    VerificationFailed,
    ArchiveInvalid,
    ValidationFailed,
    SwapFailed(String),
}

impl UpdateError {
    pub fn to_cli_error(&self) -> CliError {
        match self {
            UpdateError::UnsupportedPlatform => CliError::with_details(
                "Automatic updates are not available for this platform",
                "Install or update Spine from source with cargo, or download a release manually.",
            ),
            UpdateError::Offline => CliError::with_details(
                "Could not check for updates",
                "Check your internet connection and try again.",
            ),
            UpdateError::Timeout => CliError::with_details(
                "Update check timed out",
                "Check your internet connection and try again.",
            ),
            UpdateError::RateLimited => CliError::with_details(
                "Update service is temporarily busy",
                "Wait a few minutes and try 'spine update' again.",
            ),
            UpdateError::BadResponse => CliError::with_details(
                "Could not check for updates",
                "The update service returned an unexpected response. Try again in a moment.",
            ),
            UpdateError::NoMatchingRelease => CliError::with_details(
                "No compatible Spine release was found for this system",
                "Try again in a few minutes if a release is still publishing.",
            ),
            UpdateError::NotWritable(dir) => CliError::with_details(
                "Cannot update Spine in place",
                format!(
                    "The install directory ({}) is not writable. Check permissions or reinstall into ~/.local/bin.",
                    dir.display()
                ),
            ),
            UpdateError::Busy => CliError::with_details(
                "Another Spine update is already in progress",
                "Wait a moment and try again.",
            ),
            UpdateError::VerificationFailed => CliError::with_details(
                "The downloaded update failed verification",
                "Its SHA-256 checksum did not match. Nothing was changed.",
            ),
            UpdateError::ArchiveInvalid => CliError::with_details(
                "The downloaded update package could not be unpacked",
                "Nothing was changed.",
            ),
            UpdateError::ValidationFailed => CliError::with_details(
                "The downloaded update failed self-check",
                "The new binary did not report the expected version. Nothing was changed.",
            ),
            UpdateError::SwapFailed(reason) => CliError::with_details(
                "Could not replace the installed Spine binary",
                reason.clone(),
            ),
        }
    }

    pub fn summary(&self) -> String {
        let cli = self.to_cli_error();
        match cli.details {
            Some(details) => format!("{}. {details}", cli.message),
            None => cli.message,
        }
    }
}

impl From<UpdateError> for CliError {
    fn from(error: UpdateError) -> Self {
        error.to_cli_error()
    }
}

/// Whether automatic background update is permitted for a CLI invocation.
/// Strictly suppressed for `mcp`, `update`, `version`, JSON output, non-TTY stdout,
/// and when `SPINE_NO_AUTO_UPDATE=1`.
pub fn is_cli_auto_update_allowed(
    command: &Command,
    format: Format,
    settings: &Settings,
    stdout_is_tty: bool,
) -> bool {
    if settings.no_auto_update || !stdout_is_tty || format == Format::Json {
        return false;
    }
    if matches!(
        command,
        Command::Mcp | Command::Update { .. } | Command::Version
    ) {
        return false;
    }
    settings.state_dir().is_some() && current_target().is_some()
}

/// Whether automatic background update is permitted when launching the interactive TUI.
pub fn is_tui_auto_update_allowed(settings: &Settings) -> bool {
    !settings.no_auto_update && settings.state_dir().is_some() && current_target().is_some()
}

/// Read the cached notice to show on stderr after an interactive CLI command.
/// Purely local; never touches the network.
pub fn cached_cli_notice(settings: &Settings) -> Option<String> {
    let state_dir = settings.state_dir()?;
    let state = load_state(&state_dir);
    state
        .banner_for(current_version())
        .map(|banner| banner.cli_notice())
}

/// Spawn a detached `spine update --background` process when the local cache is
/// stale (or a newer version is known to be pending and not blocked).
/// Never blocks CLI startup or exit; silently does nothing on any error.
pub fn maybe_spawn_background_update(settings: &Settings) {
    let Some(state_dir) = settings.state_dir() else {
        return;
    };
    let now = unix_now();
    let state = load_state(&state_dir);
    if !needs_background_run(&state, now, AUTO_CHECK_INTERVAL_SECS) {
        return;
    }
    if lock_appears_active(&state_dir, now) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut cmd = ProcessCommand::new(exe);
    cmd.args(["update", "--background"])
        .env(ENV_NO_AUTO_UPDATE, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let _ = cmd.spawn();
}

pub fn needs_background_run(state: &UpdateState, now_unix: u64, interval_secs: u64) -> bool {
    !state.is_fresh(now_unix, interval_secs)
}

/// Perform an interactive `spine update` (or `spine update --check`).
pub fn run_interactive_update(
    settings: &Settings,
    check_only: bool,
) -> Result<UpdateOutcome, UpdateError> {
    let target = current_target().ok_or(UpdateError::UnsupportedPlatform)?;
    let exe_path = resolve_current_exe()?;
    let releases_url = settings.update_url.as_deref().unwrap_or(RELEASES_API_URL);
    let allow_loopback = settings.update_url.is_some();
    run_update_with(
        UpdateConfig {
            releases_url,
            allow_loopback,
            target,
            current: current_version(),
            exe_path: &exe_path,
            state_dir: settings.state_dir().as_deref(),
            check_only,
            timeouts: Timeouts::interactive(),
        },
        None,
    )
}

/// Perform a silent, throttled background update check (and atomic install if writable).
/// Used by both `spine update --background` (CLI) and `tui::jobs::auto_update` (TUI).
/// Never prints output and returns `None` if nothing user-visible needs reporting.
pub fn run_background_update(settings: &Settings) -> Option<UpdateBanner> {
    let state_dir = settings.state_dir()?;
    let target = current_target()?;
    let current = current_version();
    let now = unix_now();
    let existing = load_state(&state_dir);

    if !needs_background_run(&existing, now, AUTO_CHECK_INTERVAL_SECS) {
        return existing.banner_for(current);
    }

    let _lock = match UpdateLock::try_acquire(&state_dir, now) {
        Ok(Some(lock)) => lock,
        Ok(None) | Err(_) => return existing.banner_for(current),
    };

    let exe_path = resolve_current_exe().ok()?;
    let releases_url = settings.update_url.as_deref().unwrap_or(RELEASES_API_URL);
    let allow_loopback = settings.update_url.is_some();

    background_update_locked(
        releases_url,
        allow_loopback,
        target,
        current,
        &exe_path,
        &state_dir,
        now,
        Timeouts::background(),
    )
}

#[allow(clippy::too_many_arguments)]
fn background_update_locked(
    releases_url: &str,
    allow_loopback: bool,
    target: &str,
    current: SemVer,
    exe_path: &Path,
    state_dir: &Path,
    now: u64,
    timeouts: Timeouts,
) -> Option<UpdateBanner> {
    let release = match fetch_latest_release(releases_url, target, allow_loopback, timeouts) {
        Ok(release) => release,
        Err(UpdateError::RateLimited) => {
            let mut next = load_state(state_dir);
            next.last_checked_unix = now;
            let _ = save_state(state_dir, &next);
            return next.banner_for(current);
        }
        Err(_) => {
            // Back off 30 minutes on offline/transient check failure without
            // delaying the next check by a full 6 hours.
            let mut next = load_state(state_dir);
            next.last_checked_unix = now.saturating_sub(AUTO_CHECK_INTERVAL_SECS - 1800);
            let _ = save_state(state_dir, &next);
            return next.banner_for(current);
        }
    };

    if release.version <= current {
        let next = UpdateState {
            last_checked_unix: now,
            latest_version: Some(release.version.to_string()),
            installed_version: None,
            install_blocked: false,
        };
        let _ = save_state(state_dir, &next);
        return None;
    }

    let Some(parent) = exe_path.parent() else {
        let next = UpdateState {
            last_checked_unix: now,
            latest_version: Some(release.version.to_string()),
            installed_version: None,
            install_blocked: true,
        };
        let _ = save_state(state_dir, &next);
        return Some(UpdateBanner::Available(release.version.to_string()));
    };

    if !is_dir_writable(parent) {
        let next = UpdateState {
            last_checked_unix: now,
            latest_version: Some(release.version.to_string()),
            installed_version: None,
            install_blocked: true,
        };
        let _ = save_state(state_dir, &next);
        return Some(UpdateBanner::Available(release.version.to_string()));
    }

    match download_verify_and_install(&release, exe_path, allow_loopback, timeouts) {
        Ok(()) => {
            let next = UpdateState {
                last_checked_unix: now,
                latest_version: Some(release.version.to_string()),
                installed_version: Some(release.version.to_string()),
                install_blocked: false,
            };
            let _ = save_state(state_dir, &next);
            Some(UpdateBanner::Installed(release.version.to_string()))
        }
        Err(UpdateError::NotWritable(_)) => {
            let next = UpdateState {
                last_checked_unix: now,
                latest_version: Some(release.version.to_string()),
                installed_version: None,
                install_blocked: true,
            };
            let _ = save_state(state_dir, &next);
            Some(UpdateBanner::Available(release.version.to_string()))
        }
        Err(_) => {
            // Transient download/verification error: still record check timestamp so
            // startup does not retry on every invocation, and show nothing noisy.
            let mut next = load_state(state_dir);
            next.last_checked_unix = now;
            next.latest_version = Some(release.version.to_string());
            let _ = save_state(state_dir, &next);
            next.banner_for(current)
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Timeouts {
    connect: Duration,
    check: Duration,
    download: Duration,
}

impl Timeouts {
    fn interactive() -> Self {
        Self {
            connect: INTERACTIVE_CONNECT_TIMEOUT,
            check: INTERACTIVE_CHECK_TIMEOUT,
            download: INTERACTIVE_DOWNLOAD_TIMEOUT,
        }
    }

    fn background() -> Self {
        Self {
            connect: BACKGROUND_CONNECT_TIMEOUT,
            check: BACKGROUND_CHECK_TIMEOUT,
            download: BACKGROUND_DOWNLOAD_TIMEOUT,
        }
    }
}

struct UpdateConfig<'a> {
    releases_url: &'a str,
    allow_loopback: bool,
    target: &'a str,
    current: SemVer,
    exe_path: &'a Path,
    state_dir: Option<&'a Path>,
    check_only: bool,
    timeouts: Timeouts,
}

fn run_update_with(
    cfg: UpdateConfig<'_>,
    now_override: Option<u64>,
) -> Result<UpdateOutcome, UpdateError> {
    let now = now_override.unwrap_or_else(unix_now);
    let _lock = if !cfg.check_only {
        if let Some(dir) = cfg.state_dir {
            match UpdateLock::try_acquire(dir, now) {
                Ok(Some(lock)) => Some(lock),
                Ok(None) => return Err(UpdateError::Busy),
                Err(_) => None,
            }
        } else {
            None
        }
    } else {
        None
    };

    let release = fetch_latest_release(
        cfg.releases_url,
        cfg.target,
        cfg.allow_loopback,
        cfg.timeouts,
    )?;

    if release.version <= cfg.current {
        if let Some(dir) = cfg.state_dir {
            let next = UpdateState {
                last_checked_unix: now,
                latest_version: Some(release.version.to_string()),
                installed_version: None,
                install_blocked: false,
            };
            let _ = save_state(dir, &next);
        }
        return Ok(UpdateOutcome::UpToDate {
            current: cfg.current,
            latest: release.version,
            target: cfg.target.to_string(),
        });
    }

    if cfg.check_only {
        if let Some(dir) = cfg.state_dir {
            let mut next = load_state(dir);
            next.last_checked_unix = now;
            next.latest_version = Some(release.version.to_string());
            let _ = save_state(dir, &next);
        }
        return Ok(UpdateOutcome::Available {
            current: cfg.current,
            latest: release.version,
            target: cfg.target.to_string(),
        });
    }

    let parent = cfg
        .exe_path
        .parent()
        .ok_or_else(|| UpdateError::NotWritable(cfg.exe_path.to_path_buf()))?;
    if !is_dir_writable(parent) {
        return Err(UpdateError::NotWritable(parent.to_path_buf()));
    }

    download_verify_and_install(&release, cfg.exe_path, cfg.allow_loopback, cfg.timeouts)?;

    if let Some(dir) = cfg.state_dir {
        let next = UpdateState {
            last_checked_unix: now,
            latest_version: Some(release.version.to_string()),
            installed_version: Some(release.version.to_string()),
            install_blocked: false,
        };
        let _ = save_state(dir, &next);
    }

    Ok(UpdateOutcome::Updated {
        from: cfg.current,
        to: release.version,
        target: cfg.target.to_string(),
    })
}

fn resolve_current_exe() -> Result<PathBuf, UpdateError> {
    let exe = std::env::current_exe()
        .map_err(|e| UpdateError::SwapFailed(format!("Could not locate the spine binary: {e}")))?;
    Ok(fs::canonicalize(&exe).unwrap_or(exe))
}

fn fetch_latest_release(
    releases_url: &str,
    target: &str,
    allow_loopback: bool,
    timeouts: Timeouts,
) -> Result<ReleaseInfo, UpdateError> {
    let body = http_get_bytes(
        releases_url,
        allow_loopback,
        timeouts.connect,
        timeouts.check,
        MAX_RELEASES_BODY,
        Some("application/vnd.github+json"),
    )?;
    let releases: Vec<GitHubRelease> =
        serde_json::from_slice(&body).map_err(|_| UpdateError::BadResponse)?;
    select_latest_release(&releases, target, allow_loopback).ok_or(UpdateError::NoMatchingRelease)
}

fn download_verify_and_install(
    release: &ReleaseInfo,
    exe_path: &Path,
    allow_loopback: bool,
    timeouts: Timeouts,
) -> Result<(), UpdateError> {
    let checksum_bytes = http_get_bytes(
        &release.checksum_url,
        allow_loopback,
        timeouts.connect,
        timeouts.check,
        MAX_CHECKSUM_BODY,
        None,
    )?;
    let checksum_text =
        std::str::from_utf8(&checksum_bytes).map_err(|_| UpdateError::VerificationFailed)?;
    let expected_hash = parse_sha256_file(checksum_text, &release.archive_name)?;

    let archive_bytes = http_get_bytes(
        &release.archive_url,
        allow_loopback,
        timeouts.connect,
        timeouts.download,
        MAX_ARCHIVE_BYTES,
        None,
    )?;

    verify_sha256(&archive_bytes, &expected_hash)?;
    install_verified_archive(&archive_bytes, exe_path, release.version)
}

/// Strictly verify SHA-256 against `expected_hash` before any archive parsing or disk write.
pub fn verify_sha256(bytes: &[u8], expected_hash: &[u8; 32]) -> Result<(), UpdateError> {
    let actual = Sha256::digest(bytes);
    if actual.as_slice() == expected_hash {
        Ok(())
    } else {
        Err(UpdateError::VerificationFailed)
    }
}

/// Parse a `sha256sum` / `shasum -a 256` checksum document and extract the 32-byte digest
/// for `expected_filename`.
pub fn parse_sha256_file(text: &str, expected_filename: &str) -> Result<[u8; 32], UpdateError> {
    let non_empty: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if non_empty.is_empty() {
        return Err(UpdateError::VerificationFailed);
    }
    let mut matched: Option<&str> = None;
    for line in &non_empty {
        let mut parts = line.split_whitespace();
        let Some(hex_part) = parts.next() else {
            continue;
        };
        match parts.next() {
            Some(file_part) => {
                let normalized = file_part.trim_start_matches('*').trim_start_matches("./");
                if normalized == expected_filename {
                    matched = Some(hex_part);
                    break;
                }
            }
            None if non_empty.len() == 1 => {
                matched = Some(hex_part);
                break;
            }
            None => {}
        }
    }
    let hex_str = matched.ok_or(UpdateError::VerificationFailed)?;
    decode_hex_32(hex_str).ok_or(UpdateError::VerificationFailed)
}

fn decode_hex_32(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 || !hex.is_ascii() {
        return None;
    }
    let bytes = hex.as_bytes();
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(bytes[i * 2])?;
        let lo = hex_nibble(bytes[i * 2 + 1])?;
        *slot = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Extract the verified `.tar.gz` archive into a sibling temp file next to `exe_path`,
/// validate its `version` output matches `expected_version`, set executable permissions,
/// and atomically replace `exe_path`.
pub fn install_verified_archive(
    archive_bytes: &[u8],
    exe_path: &Path,
    expected_version: SemVer,
) -> Result<(), UpdateError> {
    let parent = exe_path
        .parent()
        .ok_or_else(|| UpdateError::NotWritable(exe_path.to_path_buf()))?;

    let mut temp = NamedTempFile::new_in(parent)
        .map_err(|_| UpdateError::NotWritable(parent.to_path_buf()))?;

    extract_spine_from_targz(archive_bytes, temp.as_file_mut())?;
    temp.as_file_mut()
        .flush()
        .map_err(|e| UpdateError::SwapFailed(e.to_string()))?;
    temp.as_file_mut()
        .sync_all()
        .map_err(|e| UpdateError::SwapFailed(e.to_string()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o755))
            .map_err(|e| UpdateError::SwapFailed(e.to_string()))?;
    }

    // Close the writable descriptor before executing (avoids Linux ETXTBSY) while
    // retaining automatic temp-file cleanup on drop if validation or persist fails.
    let temp_path = temp.into_temp_path();
    validate_binary(&temp_path, expected_version)?;
    temp_path
        .persist(exe_path)
        .map_err(|e| UpdateError::SwapFailed(e.error.to_string()))?;
    Ok(())
}

/// Safely extract only the regular `spine` (or `./spine`) binary from a `.tar.gz` buffer.
pub fn extract_spine_from_targz(
    archive_bytes: &[u8],
    writer: &mut impl Write,
) -> Result<(), UpdateError> {
    let decoder = GzDecoder::new(archive_bytes);
    let mut stream = decoder.take(MAX_UNCOMPRESSED_BYTES + 1);
    let mut header = [0u8; 512];
    let mut pax_path: Option<String> = None;
    let mut pax_size: Option<u64> = None;
    let mut gnu_long_name: Option<String> = None;

    loop {
        if !read_full_block(&mut stream, &mut header)? {
            return Err(UpdateError::ArchiveInvalid);
        }
        if header.iter().all(|&b| b == 0) {
            return Err(UpdateError::ArchiveInvalid);
        }
        verify_tar_checksum(&header)?;

        let typeflag = header[156];
        let header_size = parse_tar_size(&header[124..136])?;
        let size = pax_size.take().unwrap_or(header_size);
        let pad = (512 - (size % 512)) % 512;

        if typeflag == b'x' {
            let data = read_entry_vec(&mut stream, size, 64 * 1024)?;
            skip_exact(&mut stream, pad)?;
            parse_pax_records(&data, &mut pax_path, &mut pax_size);
            continue;
        }
        if typeflag == b'L' {
            let data = read_entry_vec(&mut stream, size, 16 * 1024)?;
            skip_exact(&mut stream, pad)?;
            let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
            gnu_long_name = std::str::from_utf8(&data[..end]).ok().map(str::to_string);
            continue;
        }
        if typeflag == b'g' {
            let skip = size.checked_add(pad).ok_or(UpdateError::ArchiveInvalid)?;
            skip_exact(&mut stream, skip)?;
            continue;
        }

        let entry_path = pax_path
            .take()
            .or_else(|| gnu_long_name.take())
            .unwrap_or_else(|| parse_ustar_path(&header));

        if matches!(typeflag, 0 | b'0') && is_spine_binary_entry(&entry_path) {
            if size == 0 || size > MAX_UNCOMPRESSED_BYTES {
                return Err(UpdateError::ArchiveInvalid);
            }
            let copied = io::copy(&mut (&mut stream).take(size), writer)
                .map_err(|_| UpdateError::ArchiveInvalid)?;
            if copied != size {
                return Err(UpdateError::ArchiveInvalid);
            }
            return Ok(());
        }

        let skip = size.checked_add(pad).ok_or(UpdateError::ArchiveInvalid)?;
        skip_exact(&mut stream, skip)?;
    }
}

fn is_spine_binary_entry(path: &str) -> bool {
    let trimmed = path.strip_prefix("./").unwrap_or(path);
    trimmed == "spine"
}

fn read_full_block(reader: &mut impl Read, buf: &mut [u8; 512]) -> Result<bool, UpdateError> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = reader
            .read(&mut buf[filled..])
            .map_err(|_| UpdateError::ArchiveInvalid)?;
        if n == 0 {
            return if filled == 0 {
                Ok(false)
            } else {
                Err(UpdateError::ArchiveInvalid)
            };
        }
        filled += n;
    }
    Ok(true)
}

fn verify_tar_checksum(header: &[u8; 512]) -> Result<(), UpdateError> {
    let expected = parse_octal(&header[148..156])?;
    let mut sum: u64 = 0;
    for (i, &b) in header.iter().enumerate() {
        sum += if (148..156).contains(&i) {
            u64::from(b' ')
        } else {
            u64::from(b)
        };
    }
    if sum == expected {
        Ok(())
    } else {
        Err(UpdateError::ArchiveInvalid)
    }
}

fn parse_octal(field: &[u8]) -> Result<u64, UpdateError> {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    let text = std::str::from_utf8(&field[..end])
        .map_err(|_| UpdateError::ArchiveInvalid)?
        .trim();
    if text.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(text, 8).map_err(|_| UpdateError::ArchiveInvalid)
}

fn parse_tar_size(field: &[u8]) -> Result<u64, UpdateError> {
    if field.first().is_some_and(|&b| b & 0x80 != 0) {
        let mut value: u64 = u64::from(field[0] & 0x7f);
        for &b in &field[1..] {
            value = value.checked_shl(8).ok_or(UpdateError::ArchiveInvalid)? | u64::from(b);
        }
        Ok(value)
    } else {
        parse_octal(field)
    }
}

fn parse_ustar_path(header: &[u8; 512]) -> String {
    let name = c_string(&header[0..100]);
    let is_ustar = &header[257..262] == b"ustar";
    if is_ustar {
        let prefix = c_string(&header[345..500]);
        if !prefix.is_empty() {
            return format!("{prefix}/{name}");
        }
    }
    name
}

fn c_string(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn read_entry_vec(reader: &mut impl Read, size: u64, cap: u64) -> Result<Vec<u8>, UpdateError> {
    if size > cap {
        return Err(UpdateError::ArchiveInvalid);
    }
    let mut out = Vec::with_capacity(size as usize);
    let copied =
        io::copy(&mut reader.take(size), &mut out).map_err(|_| UpdateError::ArchiveInvalid)?;
    if copied != size {
        return Err(UpdateError::ArchiveInvalid);
    }
    Ok(out)
}

fn skip_exact(reader: &mut impl Read, bytes: u64) -> Result<(), UpdateError> {
    if bytes == 0 {
        return Ok(());
    }
    let skipped = io::copy(&mut reader.take(bytes), &mut io::sink())
        .map_err(|_| UpdateError::ArchiveInvalid)?;
    if skipped != bytes {
        return Err(UpdateError::ArchiveInvalid);
    }
    Ok(())
}

fn parse_pax_records(data: &[u8], pax_path: &mut Option<String>, pax_size: &mut Option<u64>) {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let mut rest = text;
    while !rest.is_empty() {
        let Some((len_str, after_space)) = rest.split_once(' ') else {
            break;
        };
        let Ok(record_len) = len_str.parse::<usize>() else {
            break;
        };
        if record_len == 0 || record_len > rest.len() {
            break;
        }
        let body_len = record_len.saturating_sub(len_str.len() + 1);
        let record_body = after_space
            .get(..body_len)
            .unwrap_or("")
            .trim_end_matches('\n');
        if let Some((key, value)) = record_body.split_once('=') {
            match key {
                "path" => *pax_path = Some(value.to_string()),
                "size" => *pax_size = value.parse::<u64>().ok(),
                _ => {}
            }
        }
        rest = &rest[record_len..];
    }
}

fn validate_binary(binary_path: &Path, expected_version: SemVer) -> Result<(), UpdateError> {
    let mut child = ProcessCommand::new(binary_path)
        .arg("version")
        .env(ENV_NO_AUTO_UPDATE, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| UpdateError::ValidationFailed)?;

    let deadline = Instant::now() + VALIDATION_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(UpdateError::ValidationFailed);
            }
        }
    };
    if !status.success() {
        return Err(UpdateError::ValidationFailed);
    }
    let mut stdout = String::new();
    if let Some(out) = child.stdout.take() {
        let _ = out.take(1024).read_to_string(&mut stdout);
    }
    let expected = format!("spine {expected_version}");
    if stdout.trim() == expected {
        Ok(())
    } else {
        Err(UpdateError::ValidationFailed)
    }
}

fn http_get_bytes(
    initial_url: &str,
    allow_loopback: bool,
    connect_timeout: Duration,
    read_timeout: Duration,
    max_bytes: u64,
    accept: Option<&str>,
) -> Result<Vec<u8>, UpdateError> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(connect_timeout)
        .timeout_read(read_timeout)
        .timeout(read_timeout)
        .redirects(0)
        .user_agent(USER_AGENT)
        .build();

    let mut current = validate_transport_url(initial_url, allow_loopback)?;
    for _ in 0..=MAX_REDIRECTS {
        let mut req = agent.get(current.as_str());
        if let Some(accept) = accept {
            req = req.set("Accept", accept);
        }
        match req.call() {
            Ok(response) => {
                let status = response.status();
                if matches!(status, 301 | 302 | 303 | 307 | 308) {
                    let location = response
                        .header("Location")
                        .ok_or(UpdateError::BadResponse)?;
                    let next = current
                        .join(location)
                        .map_err(|_| UpdateError::BadResponse)?;
                    validate_transport_url(next.as_str(), allow_loopback)?;
                    current = next;
                    continue;
                }
                if !(200..300).contains(&status) {
                    return Err(map_http_status(status));
                }
                let mut buf = Vec::new();
                let copied = io::copy(&mut response.into_reader().take(max_bytes + 1), &mut buf)
                    .map_err(|_| UpdateError::BadResponse)?;
                if copied > max_bytes {
                    return Err(UpdateError::BadResponse);
                }
                return Ok(buf);
            }
            Err(ureq::Error::Status(status, _)) => return Err(map_http_status(status)),
            Err(ureq::Error::Transport(transport)) => {
                let kind = transport.kind();
                return Err(
                    if matches!(
                        kind,
                        ureq::ErrorKind::Io
                            | ureq::ErrorKind::ConnectionFailed
                            | ureq::ErrorKind::Dns
                    ) && transport
                        .to_string()
                        .to_ascii_lowercase()
                        .contains("timed out")
                    {
                        UpdateError::Timeout
                    } else {
                        UpdateError::Offline
                    },
                );
            }
        }
    }
    Err(UpdateError::BadResponse)
}

fn map_http_status(status: u16) -> UpdateError {
    match status {
        403 | 429 => UpdateError::RateLimited,
        _ => UpdateError::BadResponse,
    }
}

fn validate_transport_url(raw: &str, allow_loopback: bool) -> Result<Url, UpdateError> {
    let url = Url::parse(raw).map_err(|_| UpdateError::BadResponse)?;
    match url.scheme() {
        "https" => Ok(url),
        "http" if allow_loopback && is_loopback(&url) => Ok(url),
        _ => Err(UpdateError::BadResponse),
    }
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(domain)) => domain == "localhost" || domain.ends_with(".localhost"),
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    }
}

pub fn is_dir_writable(dir: &Path) -> bool {
    NamedTempFile::new_in(dir).is_ok()
}

pub fn load_state(state_dir: &Path) -> UpdateState {
    let path = state_dir.join(STATE_FILE_NAME);
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

pub fn save_state(state_dir: &Path, state: &UpdateState) -> io::Result<()> {
    ensure_private_dir(state_dir)?;
    let mut temp = NamedTempFile::new_in(state_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o600));
    }
    let body = serde_json::to_string_pretty(state)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    temp.write_all(body.as_bytes())?;
    temp.write_all(b"\n")?;
    temp.flush()?;
    temp.persist(state_dir.join(STATE_FILE_NAME))
        .map_err(|e| e.error)?;
    Ok(())
}

fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    if !dir.exists() {
        fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        }
    }
    Ok(())
}

fn lock_appears_active(state_dir: &Path, now_unix: u64) -> bool {
    let path = state_dir.join(LOCK_FILE_NAME);
    if !path.exists() {
        return false;
    }
    !lock_is_stale(&path, now_unix)
}

fn lock_is_stale(path: &Path, now_unix: u64) -> bool {
    if let Ok(content) = fs::read_to_string(path) {
        if let Some(ts) = content
            .lines()
            .nth(1)
            .and_then(|line| line.trim().parse::<u64>().ok())
        {
            return now_unix.saturating_sub(ts) >= LOCK_STALE_SECS;
        }
    }
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|mtime| mtime.duration_since(UNIX_EPOCH).ok())
        .is_some_and(|dur| now_unix.saturating_sub(dur.as_secs()) >= LOCK_STALE_SECS)
}

/// Exclusive lockfile preventing concurrent update downloads or binary swaps.
pub struct UpdateLock {
    path: PathBuf,
}

impl UpdateLock {
    pub fn try_acquire(state_dir: &Path, now_unix: u64) -> io::Result<Option<Self>> {
        ensure_private_dir(state_dir)?;
        let path = state_dir.join(LOCK_FILE_NAME);
        for attempt in 0..2 {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    let _ = writeln!(file, "{}\n{}", std::process::id(), now_unix);
                    return Ok(Some(Self { path }));
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    if attempt == 0 && lock_is_stale(&path, now_unix) {
                        let _ = fs::remove_file(&path);
                        continue;
                    }
                    return Ok(None);
                }
                Err(err) => return Err(err),
            }
        }
        Ok(None)
    }
}

impl Drop for UpdateLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::sync::{Arc, Barrier};
    use std::thread;

    fn build_tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut tar = Vec::new();
        for (name, content) in entries {
            let mut header = [0u8; 512];
            let name_bytes = name.as_bytes();
            header[..name_bytes.len()].copy_from_slice(name_bytes);
            header[100..108].copy_from_slice(b"0000755\0");
            header[108..116].copy_from_slice(b"0000000\0");
            header[116..124].copy_from_slice(b"0000000\0");
            let size_oct = format!("{:011o}\0", content.len());
            header[124..136].copy_from_slice(size_oct.as_bytes());
            header[136..148].copy_from_slice(b"00000000000\0");
            header[148..156].copy_from_slice(b"        ");
            header[156] = b'0';
            header[257..263].copy_from_slice(b"ustar\0");
            header[263..265].copy_from_slice(b"00");
            let chksum: u64 = header.iter().map(|&b| u64::from(b)).sum();
            let chksum_oct = format!("{chksum:06o}\0 ");
            header[148..156].copy_from_slice(chksum_oct.as_bytes());
            tar.extend_from_slice(&header);
            tar.extend_from_slice(content);
            let pad = (512 - (content.len() % 512)) % 512;
            tar.extend(std::iter::repeat_n(0u8, pad));
        }
        tar.extend(std::iter::repeat_n(0u8, 1024));
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&tar).unwrap();
        encoder.finish().unwrap()
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    #[test]
    fn semver_parsing_and_desktop_filtering() {
        assert_eq!(
            SemVer::parse_release_tag("v0.10.0"),
            Some(SemVer {
                major: 0,
                minor: 10,
                patch: 0
            })
        );
        assert_eq!(SemVer::parse_release_tag("desktop-v0.1.0"), None);
        assert_eq!(SemVer::parse_release_tag("desktop-v9.9.9"), None);
        assert_eq!(SemVer::parse_release_tag("v0.10.1-rc.1"), None);
        assert_eq!(SemVer::parse_release_tag("v0.10.1+build"), None);
        assert_eq!(SemVer::parse_release_tag("0.10.1"), None);
        assert_eq!(SemVer::parse_release_tag("v01.0.0"), None);

        let releases = vec![
            GitHubRelease {
                tag_name: "desktop-v9.9.9".into(),
                draft: false,
                prerelease: false,
                assets: vec![
                    GitHubAsset {
                        name: "spine-aarch64-apple-darwin.tar.gz".into(),
                        browser_download_url: "https://example.com/desktop.tar.gz".into(),
                    },
                    GitHubAsset {
                        name: "spine-aarch64-apple-darwin.tar.gz.sha256".into(),
                        browser_download_url: "https://example.com/desktop.sha256".into(),
                    },
                ],
            },
            GitHubRelease {
                tag_name: "v0.11.0".into(),
                draft: true,
                prerelease: false,
                assets: vec![
                    GitHubAsset {
                        name: "spine-aarch64-apple-darwin.tar.gz".into(),
                        browser_download_url: "https://example.com/draft.tar.gz".into(),
                    },
                    GitHubAsset {
                        name: "spine-aarch64-apple-darwin.tar.gz.sha256".into(),
                        browser_download_url: "https://example.com/draft.sha256".into(),
                    },
                ],
            },
            GitHubRelease {
                tag_name: "v0.10.9".into(),
                draft: false,
                prerelease: true,
                assets: vec![
                    GitHubAsset {
                        name: "spine-aarch64-apple-darwin.tar.gz".into(),
                        browser_download_url: "https://example.com/pre.tar.gz".into(),
                    },
                    GitHubAsset {
                        name: "spine-aarch64-apple-darwin.tar.gz.sha256".into(),
                        browser_download_url: "https://example.com/pre.sha256".into(),
                    },
                ],
            },
            // Mid-publish release missing macOS asset must be skipped for macOS.
            GitHubRelease {
                tag_name: "v0.10.2".into(),
                draft: false,
                prerelease: false,
                assets: vec![
                    GitHubAsset {
                        name: "spine-x86_64-unknown-linux-musl.tar.gz".into(),
                        browser_download_url: "https://example.com/linux.tar.gz".into(),
                    },
                    GitHubAsset {
                        name: "spine-x86_64-unknown-linux-musl.tar.gz.sha256".into(),
                        browser_download_url: "https://example.com/linux.sha256".into(),
                    },
                ],
            },
            GitHubRelease {
                tag_name: "v0.10.1".into(),
                draft: false,
                prerelease: false,
                assets: vec![
                    GitHubAsset {
                        name: "spine-aarch64-apple-darwin.tar.gz".into(),
                        browser_download_url: "https://example.com/v0.10.1.tar.gz".into(),
                    },
                    GitHubAsset {
                        name: "spine-aarch64-apple-darwin.tar.gz.sha256".into(),
                        browser_download_url: "https://example.com/v0.10.1.sha256".into(),
                    },
                ],
            },
            GitHubRelease {
                tag_name: "v0.9.1".into(),
                draft: false,
                prerelease: false,
                assets: vec![
                    GitHubAsset {
                        name: "spine-aarch64-apple-darwin.tar.gz".into(),
                        browser_download_url: "https://example.com/v0.9.1.tar.gz".into(),
                    },
                    GitHubAsset {
                        name: "spine-aarch64-apple-darwin.tar.gz.sha256".into(),
                        browser_download_url: "https://example.com/v0.9.1.sha256".into(),
                    },
                ],
            },
        ];

        let chosen = select_latest_release(&releases, "aarch64-apple-darwin", false).unwrap();
        assert_eq!(chosen.tag, "v0.10.1");
        assert_eq!(
            chosen.version,
            SemVer {
                major: 0,
                minor: 10,
                patch: 1
            }
        );
    }

    #[test]
    fn release_downloads_are_accepted_from_the_new_and_the_old_organisation() {
        assert!(RELEASES_API_URL.contains("/repos/cerebellar-ai/spine/"));
        for organisation in ["cerebellar-ai", "mythein"] {
            let base = format!("https://github.com/{organisation}/spine/releases/download/v0.14.0");
            let releases = [GitHubRelease {
                tag_name: "v0.14.0".into(),
                draft: false,
                prerelease: false,
                assets: [
                    "spine-aarch64-apple-darwin.tar.gz",
                    "spine-aarch64-apple-darwin.tar.gz.sha256",
                ]
                .map(|name| GitHubAsset {
                    name: name.into(),
                    browser_download_url: format!("{base}/{name}"),
                })
                .to_vec(),
            }];
            let chosen = select_latest_release(&releases, "aarch64-apple-darwin", false).unwrap();
            assert!(chosen.archive_url.starts_with(&base));
        }
    }

    /// GitHub answers a renamed repository's old path with 301 to
    /// `api.github.com/repositories/<id>/...`.
    #[test]
    fn a_moved_release_listing_is_followed() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let moved = format!("{base}/repositories/1/releases?per_page=30");
        let body = serde_json::json!([{
            "tag_name": "v0.14.0",
            "assets": [
                {"name": "spine-aarch64-apple-darwin.tar.gz", "browser_download_url": format!("{base}/a")},
                {"name": "spine-aarch64-apple-darwin.tar.gz.sha256", "browser_download_url": format!("{base}/s")}
            ]
        }])
        .to_string();
        let handle = thread::spawn(move || {
            for _ in 0..2 {
                let Ok(req) = server.recv() else { break };
                if req.url().starts_with("/repos/mythein/spine/") {
                    let header =
                        tiny_http::Header::from_bytes(b"Location", moved.as_bytes()).unwrap();
                    let _ = req.respond(tiny_http::Response::empty(301).with_header(header));
                } else {
                    let _ = req.respond(tiny_http::Response::from_string(body.clone()));
                }
            }
        });

        let release = fetch_latest_release(
            &format!("{base}/repos/mythein/spine/releases?per_page=30"),
            "aarch64-apple-darwin",
            true,
            Timeouts::interactive(),
        )
        .unwrap();
        assert_eq!(release.tag, "v0.14.0");
        let _ = handle.join();
    }

    #[test]
    fn sha256_verification_accepts_valid_and_rejects_corrupt_checksum() {
        let payload = b"spine binary archive payload";
        let hex = sha256_hex(payload);
        let checksum_doc = format!("{hex}  spine-aarch64-apple-darwin.tar.gz\n");
        let parsed = parse_sha256_file(&checksum_doc, "spine-aarch64-apple-darwin.tar.gz").unwrap();
        assert!(verify_sha256(payload, &parsed).is_ok());

        // Corrupt payload fails verification.
        assert_eq!(
            verify_sha256(b"tampered payload", &parsed),
            Err(UpdateError::VerificationFailed)
        );
        // Mismatched filename in checksum file is rejected.
        assert_eq!(
            parse_sha256_file(&checksum_doc, "spine-x86_64-apple-darwin.tar.gz"),
            Err(UpdateError::VerificationFailed)
        );
        // Malformed checksum is rejected.
        assert_eq!(
            parse_sha256_file(
                "not-hex  spine-aarch64-apple-darwin.tar.gz",
                "spine-aarch64-apple-darwin.tar.gz"
            ),
            Err(UpdateError::VerificationFailed)
        );
    }

    #[test]
    fn targz_extractor_ignores_traversal_and_extracts_spine() {
        let archive = build_tar_gz(&[
            ("../evil", b"nope"),
            ("nested/spine", b"nope"),
            ("./spine", b"real-spine-bytes"),
        ]);
        let mut out = Vec::new();
        extract_spine_from_targz(&archive, &mut out).unwrap();
        assert_eq!(out, b"real-spine-bytes");
    }

    #[cfg(unix)]
    #[test]
    fn atomic_swap_replaces_binary_and_rejects_bad_version() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("spine");
        fs::write(&exe, b"#!/bin/sh\necho 'spine 0.10.0'\n").unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();

        let good_script = b"#!/bin/sh\nif [ \"$1\" = \"version\" ]; then echo 'spine 0.10.1'; fi\n";
        let good_archive = build_tar_gz(&[("spine", good_script)]);

        // Wrong expected version fails validation and leaves original binary intact.
        let bad = install_verified_archive(
            &good_archive,
            &exe,
            SemVer {
                major: 0,
                minor: 10,
                patch: 2,
            },
        );
        assert_eq!(bad, Err(UpdateError::ValidationFailed));
        assert!(fs::read_to_string(&exe).unwrap().contains("0.10.0"));

        // Matching version atomically swaps the binary and keeps 0755 permissions.
        install_verified_archive(
            &good_archive,
            &exe,
            SemVer {
                major: 0,
                minor: 10,
                patch: 1,
            },
        )
        .unwrap();
        assert!(fs::read_to_string(&exe).unwrap().contains("0.10.1"));
        assert_eq!(
            fs::metadata(&exe).unwrap().permissions().mode() & 0o777,
            0o755
        );
        // No leftover sibling temp files.
        let entries: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn lockfile_prevents_concurrent_update_and_recovers_stale_lock() {
        let dir = tempfile::tempdir().unwrap();
        let now = 1_766_000_000u64;

        let barrier = Arc::new(Barrier::new(4));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let b = barrier.clone();
            let path = dir.path().to_path_buf();
            handles.push(thread::spawn(move || {
                b.wait();
                let lock = UpdateLock::try_acquire(&path, now).unwrap();
                let acquired = lock.is_some();
                if acquired {
                    thread::sleep(Duration::from_millis(40));
                }
                acquired
            }));
        }
        let winners: usize = handles
            .into_iter()
            .map(|h| usize::from(h.join().unwrap()))
            .sum();
        assert_eq!(winners, 1);

        // Lockfile was cleaned up on drop; new acquisition succeeds.
        let guard = UpdateLock::try_acquire(dir.path(), now).unwrap();
        assert!(guard.is_some());
        drop(guard);

        // Stale lockfile (>10m old) is recovered automatically.
        let lock_path = dir.path().join(LOCK_FILE_NAME);
        fs::write(
            &lock_path,
            format!("99999\n{}\n", now - LOCK_STALE_SECS - 5),
        )
        .unwrap();
        let recovered = UpdateLock::try_acquire(dir.path(), now).unwrap();
        assert!(recovered.is_some());
    }

    #[test]
    fn cli_auto_update_is_strictly_suppressed_in_machine_modes() {
        let dir = tempfile::tempdir().unwrap();
        let creds = dir.path().join("credentials.json");
        let enabled_settings = Settings::from_lookup(
            |name| match name {
                "SPINE_CREDENTIALS_FILE" => Some(creds.display().to_string()),
                _ => None,
            },
            None,
        );
        let disabled_settings = Settings::from_lookup(
            |name| match name {
                "SPINE_CREDENTIALS_FILE" => Some(creds.display().to_string()),
                "SPINE_NO_AUTO_UPDATE" => Some("1".into()),
                _ => None,
            },
            None,
        );

        let cmd_mcp = Command::Mcp;
        let cmd_version = Command::Version;
        let cmd_update = Command::Update {
            check: false,
            background: false,
        };
        let cmd_ask = Command::Ask {
            id: "exp-1".into(),
            question: "hi".into(),
        };

        assert!(!is_cli_auto_update_allowed(
            &cmd_mcp,
            Format::Table,
            &enabled_settings,
            true
        ));
        assert!(!is_cli_auto_update_allowed(
            &cmd_version,
            Format::Table,
            &enabled_settings,
            true
        ));
        assert!(!is_cli_auto_update_allowed(
            &cmd_update,
            Format::Table,
            &enabled_settings,
            true
        ));
        assert!(!is_cli_auto_update_allowed(
            &cmd_ask,
            Format::Json,
            &enabled_settings,
            true
        ));
        assert!(!is_cli_auto_update_allowed(
            &cmd_ask,
            Format::Table,
            &enabled_settings,
            false
        ));
        assert!(!is_cli_auto_update_allowed(
            &cmd_ask,
            Format::Table,
            &disabled_settings,
            true
        ));
        if current_target().is_some() {
            assert!(is_cli_auto_update_allowed(
                &cmd_ask,
                Format::Table,
                &enabled_settings,
                true
            ));
        }
        assert!(!is_tui_auto_update_allowed(&disabled_settings));
    }

    #[cfg(unix)]
    #[test]
    fn end_to_end_http_check_and_update_against_local_mock() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("state");
        let exe = dir.path().join("spine");
        fs::write(&exe, b"#!/bin/sh\necho 'spine 0.10.0'\n").unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();

        let new_script = b"#!/bin/sh\nif [ \"$1\" = \"version\" ]; then echo 'spine 0.10.1'; fi\n";
        let archive = build_tar_gz(&[("spine", new_script)]);
        let checksum = format!(
            "{}  spine-aarch64-apple-darwin.tar.gz\n",
            sha256_hex(&archive)
        );

        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let releases_json = serde_json::json!([
            {
                "tag_name": "desktop-v0.2.0",
                "draft": false,
                "prerelease": false,
                "assets": []
            },
            {
                "tag_name": "v0.10.1",
                "draft": false,
                "prerelease": false,
                "assets": [
                    {
                        "name": "spine-aarch64-apple-darwin.tar.gz",
                        "browser_download_url": format!("{base}/redirect-archive")
                    },
                    {
                        "name": "spine-aarch64-apple-darwin.tar.gz.sha256",
                        "browser_download_url": format!("{base}/archive.sha256")
                    }
                ]
            }
        ])
        .to_string();

        let archive_clone = archive.clone();
        let checksum_clone = checksum.clone();
        let base_clone = base.clone();
        let handle = thread::spawn(move || {
            for _ in 0..5 {
                let Ok(req) = server.recv() else { break };
                let url = req.url().to_string();
                if url.starts_with("/releases") {
                    let _ = req.respond(tiny_http::Response::from_string(releases_json.clone()));
                } else if url == "/archive.sha256" {
                    let _ = req.respond(tiny_http::Response::from_string(checksum_clone.clone()));
                } else if url == "/redirect-archive" {
                    let header = tiny_http::Header::from_bytes(
                        b"Location",
                        format!("{base_clone}/archive.tar.gz").as_bytes(),
                    )
                    .unwrap();
                    let _ = req.respond(tiny_http::Response::empty(302).with_header(header));
                } else if url == "/archive.tar.gz" {
                    let _ = req.respond(tiny_http::Response::from_data(archive_clone.clone()));
                } else {
                    let _ = req.respond(tiny_http::Response::empty(404));
                }
            }
        });

        let releases_url = format!("{base}/releases");
        let check = run_update_with(
            UpdateConfig {
                releases_url: &releases_url,
                allow_loopback: true,
                target: "aarch64-apple-darwin",
                current: SemVer {
                    major: 0,
                    minor: 10,
                    patch: 0,
                },
                exe_path: &exe,
                state_dir: Some(&state_dir),
                check_only: true,
                timeouts: Timeouts::interactive(),
            },
            Some(1_766_000_000),
        )
        .unwrap();
        assert_eq!(
            check,
            UpdateOutcome::Available {
                current: SemVer {
                    major: 0,
                    minor: 10,
                    patch: 0
                },
                latest: SemVer {
                    major: 0,
                    minor: 10,
                    patch: 1
                },
                target: "aarch64-apple-darwin".into(),
            }
        );
        // --check did not modify the binary.
        assert!(fs::read_to_string(&exe).unwrap().contains("0.10.0"));

        let updated = run_update_with(
            UpdateConfig {
                releases_url: &releases_url,
                allow_loopback: true,
                target: "aarch64-apple-darwin",
                current: SemVer {
                    major: 0,
                    minor: 10,
                    patch: 0,
                },
                exe_path: &exe,
                state_dir: Some(&state_dir),
                check_only: false,
                timeouts: Timeouts::interactive(),
            },
            Some(1_766_000_010),
        )
        .unwrap();
        assert_eq!(
            updated,
            UpdateOutcome::Updated {
                from: SemVer {
                    major: 0,
                    minor: 10,
                    patch: 0
                },
                to: SemVer {
                    major: 0,
                    minor: 10,
                    patch: 1
                },
                target: "aarch64-apple-darwin".into(),
            }
        );
        assert!(fs::read_to_string(&exe).unwrap().contains("0.10.1"));
        let saved = load_state(&state_dir);
        assert_eq!(saved.installed_version.as_deref(), Some("0.10.1"));
        assert_eq!(
            saved.banner_for(SemVer {
                major: 0,
                minor: 10,
                patch: 0
            }),
            Some(UpdateBanner::Installed("0.10.1".into()))
        );
        // Once launched on the new version, the banner clears.
        assert_eq!(
            saved.banner_for(SemVer {
                major: 0,
                minor: 10,
                patch: 1
            }),
            None
        );

        let _ = handle.join();
    }

    #[cfg(unix)]
    #[test]
    fn background_update_installs_when_writable_and_reports_available_when_readonly() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("state");
        let bin_dir = dir.path().join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let exe = bin_dir.join("spine");
        fs::write(&exe, b"#!/bin/sh\necho 'spine 0.10.0'\n").unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();

        let new_script = b"#!/bin/sh\nif [ \"$1\" = \"version\" ]; then echo 'spine 0.10.2'; fi\n";
        let archive = build_tar_gz(&[("spine", new_script)]);
        let checksum = format!(
            "{}  spine-aarch64-apple-darwin.tar.gz\n",
            sha256_hex(&archive)
        );

        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let releases_json = serde_json::json!([{
            "tag_name": "v0.10.2",
            "draft": false,
            "prerelease": false,
            "assets": [
                {
                    "name": "spine-aarch64-apple-darwin.tar.gz",
                    "browser_download_url": format!("{base}/archive.tar.gz")
                },
                {
                    "name": "spine-aarch64-apple-darwin.tar.gz.sha256",
                    "browser_download_url": format!("{base}/archive.sha256")
                }
            ]
        }])
        .to_string();

        let handle = thread::spawn(move || {
            for _ in 0..4 {
                let Ok(req) = server.recv() else { break };
                match req.url() {
                    "/releases" => {
                        let _ =
                            req.respond(tiny_http::Response::from_string(releases_json.clone()));
                    }
                    "/archive.sha256" => {
                        let _ = req.respond(tiny_http::Response::from_string(checksum.clone()));
                    }
                    "/archive.tar.gz" => {
                        let _ = req.respond(tiny_http::Response::from_data(archive.clone()));
                    }
                    _ => {
                        let _ = req.respond(tiny_http::Response::empty(404));
                    }
                }
            }
        });

        let releases_url = format!("{base}/releases");
        let current = SemVer {
            major: 0,
            minor: 10,
            patch: 0,
        };
        let now = 1_766_100_000u64;

        // 1. Read-only directory: records install_blocked and returns Available banner.
        fs::set_permissions(&bin_dir, fs::Permissions::from_mode(0o555)).unwrap();
        let ro_banner = background_update_locked(
            &releases_url,
            true,
            "aarch64-apple-darwin",
            current,
            &exe,
            &state_dir,
            now,
            Timeouts::background(),
        );
        // Restore write permission immediately so tempdir cleanup always works.
        fs::set_permissions(&bin_dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(ro_banner, Some(UpdateBanner::Available("0.10.2".into())));
        assert!(load_state(&state_dir).install_blocked);
        assert!(fs::read_to_string(&exe).unwrap().contains("0.10.0"));

        // 2. Writable directory: installs atomically and returns Installed banner.
        let rw_banner = background_update_locked(
            &releases_url,
            true,
            "aarch64-apple-darwin",
            current,
            &exe,
            &state_dir,
            now + AUTO_CHECK_INTERVAL_SECS + 1,
            Timeouts::background(),
        );
        assert_eq!(rw_banner, Some(UpdateBanner::Installed("0.10.2".into())));
        assert!(fs::read_to_string(&exe).unwrap().contains("0.10.2"));
        assert!(!needs_background_run(
            &load_state(&state_dir),
            now + AUTO_CHECK_INTERVAL_SECS + 10,
            AUTO_CHECK_INTERVAL_SECS
        ));

        let _ = handle.join();
    }

    #[test]
    fn corrupt_checksum_prevents_extraction_and_offline_fails_calmly() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("spine");
        fs::write(&exe, b"original-binary").unwrap();

        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let releases_json = serde_json::json!([{
            "tag_name": "v0.10.5",
            "draft": false,
            "prerelease": false,
            "assets": [
                {
                    "name": "spine-aarch64-apple-darwin.tar.gz",
                    "browser_download_url": format!("{base}/bad.tar.gz")
                },
                {
                    "name": "spine-aarch64-apple-darwin.tar.gz.sha256",
                    "browser_download_url": format!("{base}/bad.sha256")
                }
            ]
        }])
        .to_string();

        let handle = thread::spawn(move || {
            for _ in 0..3 {
                let Ok(req) = server.recv() else { break };
                match req.url() {
                    "/releases" => {
                        let _ =
                            req.respond(tiny_http::Response::from_string(releases_json.clone()));
                    }
                    "/bad.sha256" => {
                        let _ = req.respond(tiny_http::Response::from_string(
                            "0000000000000000000000000000000000000000000000000000000000000000  spine-aarch64-apple-darwin.tar.gz\n",
                        ));
                    }
                    "/bad.tar.gz" => {
                        let _ = req
                            .respond(tiny_http::Response::from_data(b"not-a-valid-gzip".to_vec()));
                    }
                    _ => {
                        let _ = req.respond(tiny_http::Response::empty(404));
                    }
                }
            }
        });

        let releases_url = format!("{base}/releases");
        let err = run_update_with(
            UpdateConfig {
                releases_url: &releases_url,
                allow_loopback: true,
                target: "aarch64-apple-darwin",
                current: SemVer {
                    major: 0,
                    minor: 10,
                    patch: 0,
                },
                exe_path: &exe,
                state_dir: None,
                check_only: false,
                timeouts: Timeouts::interactive(),
            },
            Some(1_766_000_000),
        )
        .unwrap_err();
        assert_eq!(err, UpdateError::VerificationFailed);
        assert_eq!(fs::read(&exe).unwrap(), b"original-binary");

        // Calm error never leaks raw URLs.
        let cli_err = err.to_cli_error();
        assert!(!cli_err.message.contains("http"));
        assert!(!cli_err.details.unwrap_or_default().contains("http"));

        // Offline error is also calm and leaks no URLs.
        let offline = UpdateError::Offline.to_cli_error();
        assert!(!offline.message.contains("http"));
        assert!(!offline.details.unwrap_or_default().contains("http"));

        let _ = handle.join();
    }

    #[cfg(unix)]
    #[test]
    fn real_system_tar_archive_extracts_and_swaps_cleanly() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let src_dir = dir.path().join("src");
        fs::create_dir_all(&src_dir).unwrap();
        let staged = src_dir.join("spine");
        fs::write(
            &staged,
            b"#!/bin/sh\nif [ \"$1\" = \"version\" ]; then echo 'spine 0.10.9'; fi\n",
        )
        .unwrap();
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755)).unwrap();

        let archive_path = dir.path().join("spine-test.tar.gz");
        let status = ProcessCommand::new("tar")
            .args(["-czf"])
            .arg(&archive_path)
            .args(["-C"])
            .arg(&src_dir)
            .arg("spine")
            .status()
            .expect("tar command runs");
        assert!(status.success());

        let archive_bytes = fs::read(&archive_path).unwrap();
        let installed = dir.path().join("installed-spine");
        fs::write(&installed, b"#!/bin/sh\necho 'spine 0.10.0'\n").unwrap();
        fs::set_permissions(&installed, fs::Permissions::from_mode(0o755)).unwrap();

        install_verified_archive(
            &archive_bytes,
            &installed,
            SemVer {
                major: 0,
                minor: 10,
                patch: 9,
            },
        )
        .unwrap();
        assert!(fs::read_to_string(&installed).unwrap().contains("0.10.9"));
    }
}
