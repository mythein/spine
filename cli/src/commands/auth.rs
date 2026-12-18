//! `spine auth`: store, check and remove the API key this machine uses.

use std::io::IsTerminal;

use serde::Deserialize;
use serde_json::Value;

use crate::cli::AuthCommand;
use crate::commands::api_client;
use crate::config::{missing_credentials, Settings};
use crate::credentials::{KeyDetails, KeyRecord, KeyType};
use crate::error::{CliError, Result};
use crate::http::{decode, ApiClient, ApiError};
use crate::output::{out, print_json, Format, TableView};
use crate::prompt;

pub fn run(command: AuthCommand, format: Format, settings: &Settings) -> Result<()> {
    match command {
        AuthCommand::Login => login(settings),
        AuthCommand::Logout { revoke } => logout(settings, revoke),
        AuthCommand::Status => status(settings),
        AuthCommand::Whoami => whoami(format, settings),
    }
}

/// `GET /v1/auth/apikey/me`: what the server knows about the presented key.
#[derive(Debug, Deserialize)]
struct SelfApiKey {
    key_id: String,
    name: String,
    #[serde(default)]
    note: Option<String>,
    details: KeyDetails,
}

/// `GET /v1/auth/whoami`.
#[derive(Debug, Deserialize)]
struct Identity {
    #[serde(default)]
    email: Option<String>,
    user_id: String,
    org_id: String,
    #[serde(default)]
    org_name: Option<String>,
}

fn login(settings: &Settings) -> Result<()> {
    let store = settings.credential_store()?;
    if store.default_key()?.is_some() {
        return Err(CliError::with_details(
            "Already logged in",
            "Run 'spine auth logout' before logging in again.",
        ));
    }

    let url = settings.new_api_key_url(&api_key_name(&machine_name()));
    out(format!("Create an API key: {}", hyperlink(&url)));
    out("");

    let key = prompt::read_api_key()?;
    let signed = store_key(settings, &key)?;
    out(format!(
        "Logged in as {} ({}). Stored API key '{}' as the default credential.",
        signed.email, signed.organization, signed.key_name
    ));
    Ok(())
}

/// Who a key that was just stored belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedIn {
    pub email: String,
    pub organization: String,
    pub key_name: String,
}

/// Failure when validating and storing a pasted key, preserving `ApiError` so
/// the full-screen interface can classify 401/403 and format with `tui_summary`.
pub enum StoreKeyError {
    Api(ApiError),
    Validation(CliError),
    Other(CliError),
}

/// Check a pasted key with the server and store it as the default credential. Nothing is
/// stored when the server refuses it.
pub fn store_key(settings: &Settings, key: &str) -> Result<SignedIn> {
    store_key_checked(settings, key).map_err(|error| match error {
        StoreKeyError::Api(e) => {
            CliError::with_details("Could not validate the API key", e.summary())
        }
        StoreKeyError::Validation(e) => {
            CliError::with_details("Could not validate the API key", e.to_string())
        }
        StoreKeyError::Other(e) => e,
    })
}

/// Same as `store_key`, returning the structured `StoreKeyError` for TUI sign-in.
pub fn store_key_checked(
    settings: &Settings,
    key: &str,
) -> std::result::Result<SignedIn, StoreKeyError> {
    let store = settings.credential_store().map_err(StoreKeyError::Other)?;
    let key = key.trim().to_string();
    if key.is_empty() {
        return Err(StoreKeyError::Other(CliError::new(
            "The API key must not be empty",
        )));
    }

    // The key is checked with the key itself, before anything is stored.
    let client = ApiClient::new(&settings.base_url, &key).map_err(StoreKeyError::Validation)?;
    let response = client
        .get_json(&["v1", "auth", "apikey", "me"], &[])
        .map_err(StoreKeyError::Api)?;
    let api_key: SelfApiKey =
        decode(&response, "the API key description").map_err(StoreKeyError::Other)?;

    let signed = SignedIn {
        email: api_key.details.user_details.email.clone(),
        organization: api_key.details.org_details.name.clone(),
        key_name: api_key.name.clone(),
    };
    let record = KeyRecord {
        key_type: KeyType::Manual,
        key,
        name: api_key.name,
        note: api_key.note,
        details: Some(api_key.details),
        extra: Default::default(),
    };
    store
        .add_key(&api_key.key_id, record)
        .map_err(StoreKeyError::Other)?;
    store
        .set_default(&api_key.key_id)
        .map_err(StoreKeyError::Other)?;
    Ok(signed)
}

fn logout(settings: &Settings, revoke: bool) -> Result<()> {
    let store = settings.credential_store()?;
    let Some((key_id, record)) = store.default_entry()? else {
        return Err(CliError::with_details(
            "No default credential is stored",
            "There is nothing to log out from. Run 'spine auth login' to log in.",
        ));
    };
    let organization = record
        .details
        .as_ref()
        .map(|details| details.org_details.name.clone())
        .unwrap_or_else(|| "unknown (not stored with this credential)".to_string());
    // The console lists the keys by name; the ID tells two of a name apart.
    let deletion_hint = || {
        format!(
            "API key ID: {key_id}\nAPI key organization: {organization}\nDelete the API key here: {}",
            hyperlink(&settings.api_keys_url())
        )
    };

    // A key minted for this machine alone is revoked with it; a pasted key
    // may be in use elsewhere and is revoked only on request.
    let revoke = revoke || record.key_type == KeyType::Generated;
    let revocation = if revoke {
        Some(
            ApiClient::new(&settings.base_url, &record.key)
                .map_err(|e| e.to_string())
                .and_then(|client| {
                    client
                        .send("DELETE", &["v1", "auth", "apikey", "me"], None)
                        .map_err(|e| e.summary())
                }),
        )
    } else {
        None
    };
    // The local credential goes either way; removing it clears the default.
    store.delete_key(&key_id)?;

    match revocation {
        Some(Err(reason)) => Err(CliError::with_details(
            "Could not revoke the API key on the server",
            format!(
                "{reason}\nRemoved the local credential.\nAPI key name: {}\n{}",
                record.name,
                deletion_hint()
            ),
        )),
        Some(Ok(())) => {
            out(format!(
                "Removed credential '{}' and revoked its API key on the server.",
                record.name
            ));
            Ok(())
        }
        None => {
            out(format!(
                "Removed credential '{}'. The API key is still active.",
                record.name
            ));
            out(deletion_hint());
            Ok(())
        }
    }
}

fn status(settings: &Settings) -> Result<()> {
    let credential = match settings.resolve_credential() {
        Ok(Some(credential)) => credential,
        Ok(None) => {
            out("Credentials available: no");
            return Err(missing_credentials());
        }
        Err(error) => {
            out("Credentials available: no");
            return Err(error);
        }
    };
    out("Credentials available: yes");

    // Live access: one authenticated request that changes nothing.
    let check = ApiClient::new(&settings.base_url, &credential.key).and_then(|client| {
        client
            .get_json(&["v1", "auth", "whoami"], &[])
            .map_err(CliError::from)
    });
    match check {
        Ok(_) => {
            out("Spine accessible: yes");
            Ok(())
        }
        Err(error) => {
            out("Spine accessible: no");
            Err(error)
        }
    }
}

fn whoami(format: Format, settings: &Settings) -> Result<()> {
    let response: Value = api_client(settings)?.get_json(&["v1", "auth", "whoami"], &[])?;
    let identity: Identity = decode(&response, "the identity")?;
    match format {
        Format::Json => print_json(&response),
        Format::Table => {
            let mut view = TableView::new(&["Property", "Value"]);
            view.property("Email", identity.email.unwrap_or_else(|| "-".into()));
            view.property("User ID", identity.user_id);
            view.property(
                "Organization",
                identity.org_name.unwrap_or_else(|| "-".into()),
            );
            view.property("Organization ID", identity.org_id);
            view.print();
        }
    }
    Ok(())
}

/// The name suggested for a key made for this machine: `spine-cli-<host>`,
/// where `<host>` is the host name up to its first dot. A machine whose host
/// name is missing or is an IP address (some networks hand those out) gets
/// plain `spine-cli`.
pub fn api_key_name(hostname: &str) -> String {
    let hostname = hostname.trim();
    let short = hostname.split('.').next().unwrap_or("").trim();
    if short.is_empty() || hostname.parse::<std::net::IpAddr>().is_ok() {
        return "spine-cli".to_string();
    }
    format!("spine-cli-{short}")
}

pub fn machine_name() -> String {
    gethostname::gethostname().to_string_lossy().into_owned()
}

/// On a terminal, make the URL clickable (OSC 8) while showing it in full;
/// elsewhere print it plainly.
fn hyperlink(url: &str) -> String {
    if std::io::stdout().is_terminal() {
        format!("\x1b]8;;{url}\x1b\\{url}\x1b]8;;\x1b\\")
    } else {
        url.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_name_uses_the_short_host_name() {
        assert_eq!(api_key_name("laptop.local"), "spine-cli-laptop");
        assert_eq!(api_key_name("workstation"), "spine-cli-workstation");
    }

    #[test]
    fn an_empty_host_name_falls_back() {
        assert_eq!(api_key_name(""), "spine-cli");
        assert_eq!(api_key_name(".local"), "spine-cli");
        assert_eq!(api_key_name("192.168.1.4"), "spine-cli");
        assert_eq!(api_key_name("::1"), "spine-cli");
    }
}
