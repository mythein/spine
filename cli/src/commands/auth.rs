//! `spine auth`: store, check and remove the API key this machine uses.

use std::io::IsTerminal;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::cli::AuthCommand;
use crate::commands::api_client;
use crate::config::{missing_credentials, Settings};
use crate::credentials::{CredentialsFile, KeyDetails, KeyRecord, KeyType};
use crate::error::{CliError, Result};
use crate::http::{decode, ApiClient, ApiError};
use crate::output::{out, print_json, Format, TableView};
use crate::prompt;

pub fn run(command: AuthCommand, format: Format, settings: &Settings) -> Result<()> {
    match command {
        AuthCommand::Login { add } => login(settings, add),
        AuthCommand::List => list(format, settings),
        AuthCommand::Switch { selector } => switch(&selector, format, settings),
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
    #[serde(default)]
    org_kind: Option<String>,
    #[serde(default)]
    org_role: Option<String>,
}

fn login(settings: &Settings, add: bool) -> Result<()> {
    // A stored key that still works is never replaced silently. One the server rejects is: that
    // is the case in which every command asks to log in again.
    let mut rejected = None;
    if !add {
        if let Some(record) = settings.credential_store()?.default_key()? {
            if !is_rejected(settings, &record.key) {
                return Err(CliError::with_details(
                    "Already logged in",
                    "Run 'spine auth logout' before logging in again, or pass '--add' to store another organization's API key.",
                ));
            }
            out(format!(
                "The stored API key '{}' is no longer accepted. Log in with a new one to replace it.",
                record.name
            ));
            rejected = Some(record);
        }
    }

    let url = settings.new_api_key_url(&api_key_name(&machine_name()));
    out(format!("Create an API key: {}", hyperlink(&url)));
    out("");

    let key = prompt::read_api_key()?;
    let signed = store_key(settings, &key, rejected.as_ref().map(|r| r.key.as_str()))?;
    crate::consent::sync_backend_with_key(settings, key.trim(), "cli");
    out(format!(
        "Logged in as {} ({}). Stored API key '{}' as the default credential.",
        signed.email, signed.organization, signed.key_name
    ));
    if let Some(record) = rejected {
        out(format!(
            "Removed the old API key '{}' from this machine.",
            record.name
        ));
    }
    Ok(())
}

/// Whether the server says this key is not valid. Anything else (no connection, a server
/// problem) proves nothing about the key, so it counts as good.
fn is_rejected(settings: &Settings, key: &str) -> bool {
    ApiClient::new(&settings.base_url, key).is_ok_and(|client| {
        matches!(
            client.get_json(&["v1", "auth", "apikey", "me"], &[]),
            Err(ApiError::Status { status: 401, .. })
        )
    })
}

fn list(format: Format, settings: &Settings) -> Result<()> {
    let file = settings.credential_store()?.load()?;
    let default_id = file.default.as_deref();
    let entries: Vec<Value> = file
        .keys
        .iter()
        .map(|(key_id, record)| {
            let org = record.details.as_ref().map(|d| &d.org_details);
            let email = record
                .details
                .as_ref()
                .map(|d| d.user_details.email.as_str());
            json!({
                "key_id": key_id,
                "name": record.name,
                "email": email,
                "org_id": org.and_then(|o| o.id.as_deref()),
                "org_name": org.map(|o| o.name.as_str()),
                "org_kind": org.and_then(|o| o.kind.as_deref()),
                "org_role": org.and_then(|o| o.role.as_deref()),
                "default": default_id == Some(key_id.as_str()),
            })
        })
        .collect();
    match format {
        Format::Json => print_json(&json!({
            "default": file.default,
            "credentials": entries,
        })),
        Format::Table => {
            if file.keys.is_empty() {
                out("No stored credentials. Run 'spine auth login' to add one.");
                return Ok(());
            }
            let mut view = TableView::new(&[
                "Default",
                "Organization",
                "Type",
                "Role",
                "Email",
                "Key Name",
                "Key ID",
            ]);
            for (key_id, record) in &file.keys {
                let org = record.details.as_ref().map(|d| &d.org_details);
                let email = record
                    .details
                    .as_ref()
                    .map(|d| d.user_details.email.as_str())
                    .unwrap_or("-");
                view.row([
                    if default_id == Some(key_id.as_str()) {
                        "*"
                    } else {
                        ""
                    },
                    org.map(|o| o.name.as_str()).unwrap_or("-"),
                    org.and_then(|o| o.kind.as_deref()).unwrap_or("-"),
                    org.and_then(|o| o.role.as_deref()).unwrap_or("-"),
                    email,
                    record.name.as_str(),
                    key_id.as_str(),
                ]);
            }
            view.print();
        }
    }
    Ok(())
}

fn select_credential(file: &CredentialsFile, selector: &str) -> Result<String> {
    let needle = selector.trim();
    if needle.is_empty() {
        return Err(CliError::new("Credential selector must not be empty"));
    }
    let lower = needle.to_ascii_lowercase();
    let keys: Vec<(&String, &KeyRecord)> = file.keys.iter().collect();
    let tiers: [fn(&str, &KeyRecord, &str) -> bool; 6] = [
        |id, _, q| id.eq_ignore_ascii_case(q),
        |_, r, q| {
            r.details
                .as_ref()
                .and_then(|d| d.org_details.id.as_deref())
                .is_some_and(|oid| oid.eq_ignore_ascii_case(q))
        },
        |_, r, q| r.name.eq_ignore_ascii_case(q),
        |_, r, q| {
            r.details
                .as_ref()
                .is_some_and(|d| d.org_details.name.eq_ignore_ascii_case(q))
        },
        |id, r, q| {
            id.to_ascii_lowercase().starts_with(q)
                || r.details
                    .as_ref()
                    .and_then(|d| d.org_details.id.as_deref())
                    .is_some_and(|oid| oid.to_ascii_lowercase().starts_with(q))
        },
        |_, r, q| {
            r.details
                .as_ref()
                .is_some_and(|d| d.org_details.name.to_ascii_lowercase().contains(q))
        },
    ];
    for predicate in tiers {
        let matches: Vec<(&String, &KeyRecord)> = keys
            .iter()
            .copied()
            .filter(|(id, rec)| predicate(id, rec, &lower))
            .collect();
        if matches.len() == 1 {
            return Ok(matches[0].0.clone());
        }
        if matches.len() > 1 {
            let options = matches
                .iter()
                .map(|(id, rec)| {
                    let org = rec
                        .details
                        .as_ref()
                        .map(|d| d.org_details.name.as_str())
                        .unwrap_or("unknown");
                    format!("  {id}  ({org})")
                })
                .collect::<Vec<_>>()
                .join("\n");
            return Err(CliError::with_details(
                format!("'{needle}' matches more than one stored credential"),
                format!("Use a more specific key ID or organization name:\n{options}"),
            ));
        }
    }
    Err(CliError::with_details(
        format!("No stored credential matches '{needle}'"),
        "Run 'spine auth list' to see stored credentials, or 'spine auth login --add' to add one.",
    ))
}

fn switch(selector: &str, format: Format, settings: &Settings) -> Result<()> {
    let store = settings.credential_store()?;
    let file = store.load()?;
    let matched_id = select_credential(&file, selector)?;
    store.set_default(&matched_id)?;
    let record = &file.keys[&matched_id];
    let org_name = record
        .details
        .as_ref()
        .map(|d| d.org_details.name.as_str())
        .unwrap_or("-");
    let org_id = record
        .details
        .as_ref()
        .and_then(|d| d.org_details.id.as_deref());
    let org_kind = record
        .details
        .as_ref()
        .and_then(|d| d.org_details.kind.as_deref());
    let org_role = record
        .details
        .as_ref()
        .and_then(|d| d.org_details.role.as_deref());
    match format {
        Format::Json => print_json(&json!({
            "key_id": matched_id,
            "name": record.name,
            "org_id": org_id,
            "org_name": org_name,
            "org_kind": org_kind,
            "org_role": org_role,
        })),
        Format::Table => {
            if let Some(role) = org_role {
                out(format!(
                    "Switched default credential to '{}' ({org_name} · {role}).",
                    record.name
                ));
            } else {
                out(format!(
                    "Switched default credential to '{}' ({org_name}).",
                    record.name
                ));
            }
        }
    }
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

/// Check a pasted key with the server and store it as the default credential, in place of
/// `rejected`, the stored key the server no longer accepts. Nothing is stored or removed when
/// the server refuses the new key.
pub fn store_key(settings: &Settings, key: &str, rejected: Option<&str>) -> Result<SignedIn> {
    store_key_checked(settings, key, rejected).map_err(|error| match error {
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
    rejected: Option<&str>,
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
    if let Some(rejected) = rejected {
        store
            .forget_key(rejected, &api_key.key_id)
            .map_err(StoreKeyError::Other)?;
    }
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
        Ok(response) => {
            out("Spine accessible: yes");
            if let Ok(identity) = decode::<Identity>(&response, "the identity") {
                if let Some(org_name) = identity.org_name {
                    out(format!("Organization: {org_name}"));
                }
                if let Some(org_kind) = identity.org_kind {
                    out(format!("Type: {org_kind}"));
                }
                if let Some(org_role) = identity.org_role {
                    out(format!("Role: {org_role}"));
                }
            }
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
            view.property("Type", identity.org_kind.unwrap_or_else(|| "-".into()));
            view.property("Role", identity.org_role.unwrap_or_else(|| "-".into()));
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

    #[test]
    fn select_credential_matches_by_id_name_and_org() {
        use crate::credentials::{OrgDetails, UserDetails};
        let mut file = CredentialsFile::default();
        let make = |name: &str, org_id: &str, org_name: &str, role: &str| KeyRecord {
            key_type: KeyType::Manual,
            key: "mth_secret".into(),
            name: name.into(),
            note: None,
            details: Some(KeyDetails {
                org_details: OrgDetails {
                    id: Some(org_id.into()),
                    name: org_name.into(),
                    kind: Some("organization".into()),
                    role: Some(role.into()),
                    extra: Default::default(),
                },
                user_details: UserDetails {
                    id: Some("u1".into()),
                    email: "ada@example.com".into(),
                    extra: Default::default(),
                },
                extra: Default::default(),
            }),
            extra: Default::default(),
        };
        file.keys.insert(
            "k-personal".into(),
            make("laptop", "org-p", "Personal", "owner"),
        );
        file.keys.insert(
            "k-acme".into(),
            make("work", "org-a", "Acme Labs", "member"),
        );
        assert_eq!(select_credential(&file, "k-acme").unwrap(), "k-acme");
        assert_eq!(select_credential(&file, "ORG-A").unwrap(), "k-acme");
        assert_eq!(select_credential(&file, "acme labs").unwrap(), "k-acme");
        assert_eq!(select_credential(&file, "acme").unwrap(), "k-acme");
        assert_eq!(select_credential(&file, "laptop").unwrap(), "k-personal");
        assert!(select_credential(&file, "unknown").is_err());
    }
}
