//! Where the CLI finds its settings: environment variables and the home
//! directory. The Python SDK in `sdk/` resolves the same names the same way.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::credentials::CredentialStore;
use crate::error::{CliError, Result};

pub const DEFAULT_BASE_URL: &str = "https://api.cerebellar.si";
pub const DEFAULT_CONSOLE_URL: &str = "https://cerebellar.si";

pub const ENV_API_KEY: &str = "SPINE_API_KEY";
pub const ENV_BASE_URL: &str = "SPINE_BASE_URL";
pub const ENV_CONSOLE_URL: &str = "SPINE_CONSOLE_URL";
pub const ENV_CREDENTIALS_FILE: &str = "SPINE_CREDENTIALS_FILE";
/// Test/headless hook: never try to launch a desktop browser.
pub const ENV_NO_BROWSER: &str = "SPINE_NO_BROWSER";
/// Opt out of automatic background update checks and installs.
pub const ENV_NO_AUTO_UPDATE: &str = "SPINE_NO_AUTO_UPDATE";
/// Non-interactive legal consent acceptance (must equal `LEGAL_POLICY_VERSION`).
pub const ENV_ACCEPT_TERMS: &str = "SPINE_ACCEPT_TERMS";
/// Test hook: override the release discovery endpoint URL.
pub const ENV_UPDATE_URL: &str = "SPINE_UPDATE_URL";
/// Test hook: how long to wait between polls of a server-side job.
const ENV_POLL_INTERVAL_MS: &str = "SPINE_POLL_INTERVAL_MS";

const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Where the API key in use came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialSource {
    Environment,
    Stored,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveCredential {
    pub key: String,
    pub source: CredentialSource,
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub base_url: String,
    pub console_url: String,
    pub poll_interval: Duration,
    pub no_browser: bool,
    pub no_auto_update: bool,
    pub accept_terms_env: Option<String>,
    pub update_url: Option<String>,
    env_api_key: Option<String>,
    credentials_path: Option<PathBuf>,
}

impl Settings {
    pub fn from_env() -> Self {
        Self::from_lookup(|name| std::env::var(name).ok(), std::env::home_dir())
    }

    /// Build the settings from a variable lookup and a home directory, so
    /// tests never touch the process environment.
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>, home: Option<PathBuf>) -> Self {
        let non_empty = |name: &str| {
            get(name)
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        let url = |name: &str, default: &str| {
            non_empty(name)
                .unwrap_or_else(|| default.to_string())
                .trim_end_matches('/')
                .to_string()
        };
        let credentials_path = non_empty(ENV_CREDENTIALS_FILE)
            .map(PathBuf::from)
            .or_else(|| home.map(|home| home.join(".spine").join("credentials.json")));
        let poll_interval = non_empty(ENV_POLL_INTERVAL_MS)
            .and_then(|value| value.parse::<u64>().ok())
            .map(Duration::from_millis)
            .unwrap_or(DEFAULT_POLL_INTERVAL);
        let no_browser = non_empty(ENV_NO_BROWSER)
            .map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
            .unwrap_or(false);
        let no_auto_update = non_empty(ENV_NO_AUTO_UPDATE)
            .map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
            .unwrap_or(false);
        Self {
            base_url: url(ENV_BASE_URL, DEFAULT_BASE_URL),
            console_url: url(ENV_CONSOLE_URL, DEFAULT_CONSOLE_URL),
            poll_interval,
            no_browser,
            no_auto_update,
            accept_terms_env: non_empty(ENV_ACCEPT_TERMS),
            update_url: non_empty(ENV_UPDATE_URL),
            env_api_key: non_empty(ENV_API_KEY),
            credentials_path,
        }
    }

    pub fn credentials_path(&self) -> Result<&Path> {
        self.credentials_path.as_deref().ok_or_else(|| {
            CliError::with_details(
                "Cannot locate the credentials file",
                format!("No home directory was found. Set {ENV_CREDENTIALS_FILE} to a file path."),
            )
        })
    }

    /// Directory where Spine keeps local state (credentials, consent, update cache, lockfile).
    pub fn state_dir(&self) -> Option<PathBuf> {
        self.credentials_path
            .as_deref()
            .and_then(Path::parent)
            .map(|parent| {
                if parent.as_os_str().is_empty() {
                    PathBuf::from(".")
                } else {
                    parent.to_path_buf()
                }
            })
    }

    pub fn credential_store(&self) -> Result<CredentialStore> {
        Ok(CredentialStore::new(self.credentials_path()?))
    }

    /// The API key to use: `SPINE_API_KEY` when set and not empty, otherwise
    /// the stored default credential, otherwise none.
    pub fn resolve_credential(&self) -> Result<Option<ActiveCredential>> {
        if let Some(key) = &self.env_api_key {
            return Ok(Some(ActiveCredential {
                key: key.clone(),
                source: CredentialSource::Environment,
            }));
        }
        let stored = self.credential_store()?.default_key()?;
        Ok(stored.map(|record| ActiveCredential {
            key: record.key,
            source: CredentialSource::Stored,
        }))
    }

    /// Whether the key in use comes from `SPINE_API_KEY`, not from the stored credentials.
    pub fn uses_environment_key(&self) -> bool {
        self.env_api_key.is_some()
    }

    /// The API key to use, or the error every authenticated command shows
    /// when there is none.
    pub fn require_credential(&self) -> Result<ActiveCredential> {
        self.resolve_credential()?.ok_or_else(missing_credentials)
    }

    /// The console page that creates an API key with the given name:
    /// `<console>/platform/keys/new?name=<name>`.
    pub fn new_api_key_url(&self, key_name: &str) -> String {
        format!(
            "{}/platform/keys/new?name={}",
            self.console_url,
            percent_encode(key_name)
        )
    }

    /// The console page that lists the API keys, where one can be deleted:
    /// `<console>/platform/keys`.
    pub fn api_keys_url(&self) -> String {
        format!("{}/platform/keys", self.console_url)
    }

    /// Canonical Terms of Use URL (`<console>/terms`).
    pub fn terms_url(&self) -> String {
        format!("{}/terms", self.console_url)
    }

    /// Canonical Privacy Policy URL (`<console>/privacy`).
    pub fn privacy_url(&self) -> String {
        format!("{}/privacy", self.console_url)
    }
}

/// Percent-encode a value for use inside a URL (everything but unreserved
/// characters).
fn percent_encode(segment: &str) -> String {
    use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
    const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'~');
    utf8_percent_encode(segment, SEGMENT).to_string()
}

pub fn missing_credentials() -> CliError {
    CliError::with_details(
        "No Spine credentials are available",
        format!("Run 'spine auth login' or set {ENV_API_KEY}."),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn settings(vars: &[(&str, &str)], home: Option<&str>) -> Settings {
        let map: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Settings::from_lookup(|name| map.get(name).cloned(), home.map(PathBuf::from))
    }

    #[test]
    fn defaults_apply_when_nothing_is_set() {
        let s = settings(&[], Some("/home/ada"));
        assert_eq!(s.base_url, "https://api.cerebellar.si");
        assert_eq!(s.console_url, "https://cerebellar.si");
        assert_eq!(
            s.credentials_path().unwrap(),
            Path::new("/home/ada/.spine/credentials.json")
        );
        assert_eq!(s.poll_interval, Duration::from_secs(2));
    }

    #[test]
    fn addresses_from_before_the_rename_are_used_as_the_user_set_them() {
        let s = settings(
            &[
                (ENV_BASE_URL, "https://api.mythein.com"),
                (ENV_CONSOLE_URL, "https://mythein.com/"),
            ],
            None,
        );
        assert_eq!(s.base_url, "https://api.mythein.com");
        assert_eq!(s.api_keys_url(), "https://mythein.com/platform/keys");
        assert_eq!(s.terms_url(), "https://mythein.com/terms");
    }

    #[test]
    fn empty_variables_count_as_unset() {
        let s = settings(
            &[
                (ENV_BASE_URL, ""),
                (ENV_CONSOLE_URL, "  "),
                (ENV_API_KEY, ""),
                (ENV_CREDENTIALS_FILE, ""),
            ],
            Some("/home/ada"),
        );
        assert_eq!(s.base_url, DEFAULT_BASE_URL);
        assert_eq!(s.console_url, DEFAULT_CONSOLE_URL);
        assert_eq!(s.env_api_key, None);
        assert_eq!(
            s.credentials_path().unwrap(),
            Path::new("/home/ada/.spine/credentials.json")
        );
    }

    #[test]
    fn trailing_slashes_are_dropped_from_urls() {
        let s = settings(
            &[
                (ENV_BASE_URL, "http://127.0.0.1:8080/api//"),
                (ENV_CONSOLE_URL, "https://console.example/"),
            ],
            None,
        );
        assert_eq!(s.base_url, "http://127.0.0.1:8080/api");
        assert_eq!(s.console_url, "https://console.example");
    }

    #[test]
    fn credentials_file_override_wins_over_home() {
        let s = settings(
            &[(ENV_CREDENTIALS_FILE, "/tmp/x/creds.json")],
            Some("/home/ada"),
        );
        assert_eq!(
            s.credentials_path().unwrap(),
            Path::new("/tmp/x/creds.json")
        );
    }

    #[test]
    fn missing_home_is_an_error_only_when_the_path_is_needed() {
        let s = settings(&[(ENV_API_KEY, "k")], None);
        assert!(s.credentials_path().is_err());
        // The environment key needs no file.
        assert_eq!(
            s.resolve_credential().unwrap().unwrap().source,
            CredentialSource::Environment
        );
    }

    #[test]
    fn environment_key_is_trimmed() {
        let s = settings(&[(ENV_API_KEY, " key-1\n")], None);
        assert_eq!(s.resolve_credential().unwrap().unwrap().key, "key-1");
    }

    #[test]
    fn console_urls_have_the_agreed_shape() {
        let s = settings(&[], None);
        assert_eq!(
            s.new_api_key_url("spine-cli-laptop"),
            "https://cerebellar.si/platform/keys/new?name=spine-cli-laptop"
        );
        assert_eq!(
            s.new_api_key_url("spine-cli-my laptop&co"),
            "https://cerebellar.si/platform/keys/new?name=spine-cli-my%20laptop%26co"
        );
        assert_eq!(s.api_keys_url(), "https://cerebellar.si/platform/keys");
        let s = settings(&[(ENV_CONSOLE_URL, "http://localhost:3000/")], None);
        assert_eq!(s.api_keys_url(), "http://localhost:3000/platform/keys");
    }
}
