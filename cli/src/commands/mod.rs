//! One module per command group.

pub mod auth;
pub mod billing;
pub mod experience;
pub mod format;
pub mod mcp;
pub mod org;
pub mod project;
pub mod update;
pub mod usage;

use crate::config::Settings;
use crate::error::Result;
use crate::http::ApiClient;

/// A client for the API, authenticated with the active credential.
pub fn api_client(settings: &Settings) -> Result<ApiClient> {
    let credential = settings.require_credential()?;
    ApiClient::new(&settings.base_url, &credential.key)
}
