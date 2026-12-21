//! The credentials file shared by the CLI and the Python SDK.
//!
//! One JSON document (by default `~/.spine/credentials.json`):
//!
//! ```json
//! {
//!   "version": 1,
//!   "default": "<key id>",
//!   "keys": {
//!     "<key id>": {
//!       "type": "manual",
//!       "key": "<the API key>",
//!       "name": "<key name>",
//!       "note": "<key note>",
//!       "details": {
//!         "org_details": {"id": "<uuid>", "name": "<organization>"},
//!         "user_details": {"id": "<uuid>", "email": "<email>"}
//!       }
//!     }
//!   }
//! }
//! ```
//!
//! The file holds live API keys: its directory is created with mode 0700 and
//! the file is written with mode 0600 through a temporary file and a rename,
//! so it is never seen half written. Fields this version does not know are
//! kept when the file is rewritten.

use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{CliError, Result};

pub const FILE_VERSION: u64 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrgDetails {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserDetails {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub email: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Who an API key belongs to, as the server reported it at login.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyDetails {
    pub org_details: OrgDetails,
    pub user_details: UserDetails,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyType {
    /// A key the user created in the console and pasted into `auth login`.
    /// Logging out removes it locally only.
    Manual,
    /// A key that was minted for this machine alone. Nothing writes this
    /// type yet; logging out of one also revokes it on the server.
    Generated,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyRecord {
    #[serde(rename = "type")]
    pub key_type: KeyType,
    pub key: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<KeyDetails>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn file_version() -> u64 {
    FILE_VERSION
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CredentialsFile {
    #[serde(default = "file_version")]
    pub version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default)]
    pub keys: BTreeMap<String, KeyRecord>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for CredentialsFile {
    fn default() -> Self {
        Self {
            version: FILE_VERSION,
            default: None,
            keys: BTreeMap::new(),
            extra: Map::new(),
        }
    }
}

/// Named API keys with an optional default, kept in one JSON file.
#[derive(Debug, Clone)]
pub struct CredentialStore {
    path: PathBuf,
}

impl CredentialStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Store `record` under `key_id`, replacing any record already there.
    pub fn add_key(&self, key_id: &str, record: KeyRecord) -> Result<()> {
        let mut file = self.load()?;
        file.keys.insert(key_id.to_string(), record);
        self.save(&file)
    }

    /// Remove the key stored under `key_id`; the default is cleared when it
    /// pointed at this key. Returns whether a key was removed.
    pub fn delete_key(&self, key_id: &str) -> Result<bool> {
        let mut file = self.load()?;
        if file.keys.remove(key_id).is_none() {
            return Ok(false);
        }
        if file.default.as_deref() == Some(key_id) {
            file.default = None;
        }
        self.save(&file)?;
        Ok(true)
    }

    /// Forget a key the server no longer accepts, wherever it is stored, except under `keep`
    /// (the id of the key that took its place). Other credentials stay.
    pub fn forget_key(&self, key: &str, keep: &str) -> Result<()> {
        let mut file = self.load()?;
        let before = file.keys.len();
        file.keys
            .retain(|key_id, record| key_id == keep || record.key.trim() != key.trim());
        if file.keys.len() == before {
            return Ok(());
        }
        if (file.default.as_ref()).is_some_and(|key_id| !file.keys.contains_key(key_id)) {
            file.default = None;
        }
        self.save(&file)
    }

    /// Make `key_id` the default credential. It must be stored already.
    pub fn set_default(&self, key_id: &str) -> Result<()> {
        let mut file = self.load()?;
        if !file.keys.contains_key(key_id) {
            return Err(CliError::new(format!(
                "No credential is stored under '{key_id}'"
            )));
        }
        file.default = Some(key_id.to_string());
        self.save(&file)
    }

    /// The default credential with its id, or `None` when no default is set
    /// or it points at a key that is no longer stored.
    pub fn default_entry(&self) -> Result<Option<(String, KeyRecord)>> {
        let mut file = self.load()?;
        let Some(key_id) = file.default.take() else {
            return Ok(None);
        };
        Ok(file.keys.remove(&key_id).map(|record| (key_id, record)))
    }

    pub fn default_key(&self) -> Result<Option<KeyRecord>> {
        Ok(self.default_entry()?.map(|(_, record)| record))
    }

    pub fn load(&self) -> Result<CredentialsFile> {
        let raw = match fs::read_to_string(&self.path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(CredentialsFile::default()),
            Err(e) => {
                return Err(CliError::with_details(
                    "Could not read the credentials file",
                    format!("{}: {e}", self.path.display()),
                ))
            }
        };
        parse(&raw).map_err(|reason| {
            CliError::with_details(
                "The credentials file is not valid",
                format!("{}: {reason}", self.path.display()),
            )
        })
    }

    fn save(&self, file: &CredentialsFile) -> Result<()> {
        self.write(file).map_err(|e| {
            CliError::with_details(
                "Could not write the credentials file",
                format!("{}: {e}", self.path.display()),
            )
        })
    }

    fn write(&self, file: &CredentialsFile) -> std::io::Result<()> {
        let directory = match self.path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        if !directory.is_dir() {
            create_private_dir(directory)?;
        }
        let mut json = serde_json::to_string_pretty(file).map_err(std::io::Error::other)?;
        json.push('\n');

        let file_name = self
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "credentials.json".to_string());
        // The temporary file is created next to the destination (so the
        // rename stays on one filesystem) and readable by the owner only.
        let mut temporary = tempfile::Builder::new()
            .prefix(&format!(".{file_name}."))
            .tempfile_in(directory)?;
        temporary.write_all(json.as_bytes())?;
        temporary.as_file().sync_all()?;
        restrict_to_owner(temporary.path())?;
        temporary.persist(&self.path).map_err(|e| e.error)?;
        Ok(())
    }
}

fn parse(raw: &str) -> std::result::Result<CredentialsFile, String> {
    let value: Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    if let Some(version) = value.get("version") {
        if version.as_u64() != Some(FILE_VERSION) {
            return Err(format!(
                "unsupported file version {version} (this version of spine reads version {FILE_VERSION})"
            ));
        }
    }
    serde_json::from_value(value).map_err(|e| e.to_string())
}

#[cfg(unix)]
fn create_private_dir(directory: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    // The mode given at creation is masked by the umask; set it exactly.
    fs::set_permissions(directory, fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn create_private_dir(directory: &Path) -> std::io::Result<()> {
    fs::create_dir_all(directory)
}

#[cfg(unix)]
fn restrict_to_owner(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn restrict_to_owner(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(key: &str, name: &str) -> KeyRecord {
        KeyRecord {
            key_type: KeyType::Manual,
            key: key.to_string(),
            name: name.to_string(),
            note: Some("a note".to_string()),
            details: Some(KeyDetails {
                org_details: OrgDetails {
                    id: Some("org-1".to_string()),
                    name: "Example Lab".to_string(),
                    kind: None,
                    role: None,
                    extra: Map::new(),
                },
                user_details: UserDetails {
                    id: Some("user-1".to_string()),
                    email: "ada@example.com".to_string(),
                    extra: Map::new(),
                },
                extra: Map::new(),
            }),
            extra: Map::new(),
        }
    }

    fn store() -> (tempfile::TempDir, CredentialStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = CredentialStore::new(dir.path().join("nested").join("credentials.json"));
        (dir, store)
    }

    #[test]
    fn a_missing_file_is_an_empty_store() {
        let (_dir, store) = store();
        assert_eq!(store.load().unwrap(), CredentialsFile::default());
        assert_eq!(store.default_key().unwrap(), None);
    }

    #[test]
    fn add_then_set_default_round_trips() {
        let (_dir, store) = store();
        store.add_key("k1", record("secret-1", "laptop")).unwrap();
        assert_eq!(store.default_key().unwrap(), None);
        store.set_default("k1").unwrap();
        let (id, stored) = store.default_entry().unwrap().unwrap();
        assert_eq!(id, "k1");
        assert_eq!(stored, record("secret-1", "laptop"));
    }

    #[test]
    fn set_default_requires_a_stored_key() {
        let (_dir, store) = store();
        assert!(store.set_default("nope").is_err());
    }

    #[test]
    fn deleting_the_default_key_clears_the_default_and_keeps_others() {
        let (_dir, store) = store();
        store.add_key("k1", record("secret-1", "one")).unwrap();
        store.add_key("k2", record("secret-2", "two")).unwrap();
        store.set_default("k1").unwrap();
        assert!(store.delete_key("k1").unwrap());
        assert!(!store.delete_key("k1").unwrap());
        let file = store.load().unwrap();
        assert_eq!(file.default, None);
        assert_eq!(file.keys.keys().collect::<Vec<_>>(), vec!["k2"]);
    }

    #[test]
    fn a_default_pointing_at_a_missing_key_counts_as_no_default() {
        let (_dir, store) = store();
        store.add_key("k1", record("secret-1", "one")).unwrap();
        let path = store.path.clone();
        let mut value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        value["default"] = Value::String("gone".to_string());
        fs::write(&path, value.to_string()).unwrap();
        assert_eq!(store.default_entry().unwrap(), None);
    }

    #[test]
    fn the_written_document_has_the_documented_shape() {
        let (_dir, store) = store();
        store.add_key("k1", record("secret-1", "laptop")).unwrap();
        store.set_default("k1").unwrap();
        let raw = fs::read_to_string(&store.path).unwrap();
        assert!(raw.ends_with("}\n"));
        let value: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "version": 1,
                "default": "k1",
                "keys": {
                    "k1": {
                        "type": "manual",
                        "key": "secret-1",
                        "name": "laptop",
                        "note": "a note",
                        "details": {
                            "org_details": {"id": "org-1", "name": "Example Lab"},
                            "user_details": {"id": "user-1", "email": "ada@example.com"}
                        }
                    }
                }
            })
        );
    }

    #[test]
    fn unknown_fields_survive_a_rewrite() {
        let (_dir, store) = store();
        fs::create_dir_all(store.path.parent().unwrap()).unwrap();
        fs::write(
            &store.path,
            r#"{"version":1,"future":{"a":1},"keys":{"k1":{"type":"manual","key":"s","name":"n","color":"blue"}}}"#,
        )
        .unwrap();
        store.add_key("k2", record("secret-2", "two")).unwrap();
        let value: Value = serde_json::from_str(&fs::read_to_string(&store.path).unwrap()).unwrap();
        assert_eq!(value["future"]["a"], 1);
        assert_eq!(value["keys"]["k1"]["color"], "blue");
        assert_eq!(value["keys"]["k2"]["name"], "two");
    }

    #[test]
    fn a_newer_file_version_is_refused_and_left_untouched() {
        let (_dir, store) = store();
        fs::create_dir_all(store.path.parent().unwrap()).unwrap();
        let newer = r#"{"version":2,"keys":{}}"#;
        fs::write(&store.path, newer).unwrap();
        let error = store.add_key("k1", record("s", "n")).unwrap_err();
        assert_eq!(error.message, "The credentials file is not valid");
        assert!(error
            .details
            .unwrap()
            .contains("unsupported file version 2"));
        assert_eq!(fs::read_to_string(&store.path).unwrap(), newer);
    }

    #[test]
    fn invalid_json_is_reported_with_the_path() {
        let (_dir, store) = store();
        fs::create_dir_all(store.path.parent().unwrap()).unwrap();
        fs::write(&store.path, "{not json").unwrap();
        let error = store.default_key().unwrap_err();
        assert!(error.details.unwrap().contains("credentials.json"));
    }

    #[cfg(unix)]
    #[test]
    fn directory_and_file_are_private_to_the_owner() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, store) = store();
        store.add_key("k1", record("secret-1", "laptop")).unwrap();
        let dir_mode = fs::metadata(store.path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode();
        let file_mode = fs::metadata(&store.path).unwrap().permissions().mode();
        assert_eq!(dir_mode & 0o777, 0o700);
        assert_eq!(file_mode & 0o777, 0o600);
    }

    #[test]
    fn no_temporary_file_is_left_behind() {
        let (_dir, store) = store();
        store.add_key("k1", record("secret-1", "laptop")).unwrap();
        store.add_key("k2", record("secret-2", "desk")).unwrap();
        let names: Vec<String> = fs::read_dir(store.path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["credentials.json"]);
    }

    #[test]
    fn the_shared_fixture_parses() {
        let raw = include_str!("../../tests/fixtures/credentials-v1.json");
        let file = parse(raw).unwrap();
        assert_eq!(
            file.default.as_deref(),
            Some("5f0c1b1e-0000-4000-8000-000000000001")
        );
        let record = &file.keys["5f0c1b1e-0000-4000-8000-000000000001"];
        assert_eq!(record.key_type, KeyType::Manual);
        assert_eq!(record.key, "fixture-key-not-a-real-secret");
        assert_eq!(record.name, "spine-cli-fixture");
        let details = record.details.as_ref().unwrap();
        assert_eq!(details.org_details.name, "Example Lab");
        assert_eq!(details.user_details.email, "ada@example.com");
        // A record written before details were stored still loads.
        let legacy = &file.keys["5f0c1b1e-0000-4000-8000-000000000002"];
        assert_eq!(legacy.details, None);
        assert_eq!(legacy.note, None);
    }
}
