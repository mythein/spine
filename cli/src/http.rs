//! The HTTP side of the CLI: one client for the API (which carries the API
//! key) and one for signed download links (which never does).

use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::Value;
use url::{Host, Url};

use crate::error::CliError;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// How long an answer in words may take: the platform waits up to three minutes for a
/// served model's interpreter, so the CLI waits a little longer than that.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(200);
const DOWNLOAD_READ_TIMEOUT: Duration = Duration::from_secs(120);
const UPLOAD_WRITE_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_TRANSIENT_RETRIES: usize = 3;
const USER_AGENT: &str = concat!("spine-cli/", env!("CARGO_PKG_VERSION"));
/// Error bodies are short; anything longer than this is not read.
const MAX_ERROR_BODY: u64 = 64 * 1024;

/// A failed API call, before it is turned into the message the user sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    /// The server answered with a status outside 2xx.
    Status {
        status: u16,
        detail: Option<String>,
        method: &'static str,
        path: String,
    },
    Timeout {
        base_url: String,
    },
    Connection {
        base_url: String,
        reason: String,
    },
    /// A 2xx answer whose body was not what the contract promises.
    BadResponse {
        reason: String,
        method: &'static str,
        path: String,
    },
}

impl ApiError {
    /// One line that says what went wrong, for callers that add their own
    /// headline.
    pub fn summary(&self) -> String {
        match self {
            ApiError::Status {
                status,
                detail,
                method,
                path,
            } => {
                let detail = detail.as_deref().unwrap_or("The request failed");
                format!("{detail} (HTTP {status} from {method} {path})")
            }
            ApiError::Timeout { base_url } => {
                format!("The request to {base_url} timed out")
            }
            ApiError::Connection { base_url, reason } => {
                format!("Could not reach {base_url}: {reason}")
            }
            ApiError::BadResponse {
                reason,
                method,
                path,
            } => format!("Unexpected response from {method} {path}: {reason}"),
        }
    }

    /// Calm, plain-language summary for user-facing TUI banners and errors.
    /// Never exposes raw API URLs, IP addresses, hostnames, HTTP verbs, or env-var hints.
    pub fn tui_summary(&self) -> String {
        match self {
            ApiError::Status { status, detail, .. } => match status {
                401 => "Your API key was rejected. Sign in again with /login.".into(),
                402 => "Please check your billing balance before continuing.".into(),
                403 => safe_tui_detail(detail.as_deref())
                    .unwrap_or_else(|| "This account cannot perform that action right now.".into()),
                404 => "That item could not be found.".into(),
                409 => safe_tui_detail(detail.as_deref())
                    .unwrap_or_else(|| "That action cannot be completed right now.".into()),
                422 => safe_tui_detail(detail.as_deref())
                    .unwrap_or_else(|| "Please check the input and try again.".into()),
                429 => "Too many requests right now. Please wait a moment and try again.".into(),
                500..=599 => {
                    "Spine is temporarily unavailable. Please try again in a moment.".into()
                }
                _ => safe_tui_detail(detail.as_deref()).unwrap_or_else(|| {
                    "The request could not be completed. Please try again.".into()
                }),
            },
            ApiError::Timeout { .. } => {
                "The request timed out. Please try again in a moment.".into()
            }
            ApiError::Connection { .. } => {
                "Spine is temporarily unreachable. Please check your connection and try again."
                    .into()
            }
            ApiError::BadResponse { .. } => {
                "Received an unexpected response. Please try again in a moment.".into()
            }
        }
    }
}

fn safe_tui_detail(detail: Option<&str>) -> Option<String> {
    let text = detail?.trim();
    if text.is_empty() || text.len() > 240 {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    if lower.contains("http://")
        || lower.contains("https://")
        || lower.contains("127.0.0.")
        || lower.contains("localhost")
        || lower.contains("spine_base_url")
        || lower.contains("api url")
        || !crate::opaque::is_safe_public_text(text, 240, false)
    {
        return None;
    }
    Some(text.to_string())
}

impl From<ApiError> for CliError {
    fn from(error: ApiError) -> Self {
        if std::env::var_os("SPINE_TUI_ERRORS").is_some_and(|v| !v.is_empty() && v != "0") {
            return CliError::new(error.tui_summary());
        }
        // Nothing was wrong with the input, and nothing was made: the answer stands by itself.
        if let ApiError::Status {
            detail: Some(detail),
            ..
        } = &error
        {
            if crate::opaque::is_unsupported(detail) {
                return CliError::with_details(detail.trim(), "Nothing was created.");
            }
        }
        let (message, hint): (String, Option<&str>) = match &error {
            ApiError::Status { status, .. } => match status {
                400 => ("The request was not accepted".into(), None),
                401 => (
                    "Authentication failed".into(),
                    Some("The API key was rejected. Check it, or log in again with 'spine auth login'."),
                ),
                402 => (
                    "Billing problem".into(),
                    Some("The account cannot pay for this request. See 'spine billing balance'."),
                ),
                // A refusal has more than one cause (a part of the service that is not open
                // yet, a credential without the right): when the server says which, its own
                // words are the explanation, and the credential is blamed only when it says nothing.
                403 => match &error {
                    ApiError::Status {
                        detail: Some(_), ..
                    } => ("The request was refused".into(), None),
                    _ => (
                        "Permission denied".into(),
                        Some("This credential is not allowed to do that."),
                    ),
                },
                404 => ("Not found".into(), None),
                422 => ("The server rejected the input".into(), None),
                429 => (
                    "Rate limit reached".into(),
                    Some("Wait a moment, then try again."),
                ),
                500..=599 => (
                    "The server could not handle the request".into(),
                    Some("This is a problem on the server side. Try again later."),
                ),
                other => (format!("The request failed (HTTP {other})"), None),
            },
            ApiError::Timeout { .. } => (
                "The request timed out".into(),
                Some("Check the network connection, then try again."),
            ),
            ApiError::Connection { .. } => (
                "Could not connect to Spine".into(),
                Some("Check the network connection and SPINE_BASE_URL."),
            ),
            ApiError::BadResponse { .. } => {
                ("The server returned an unexpected response".into(), None)
            }
        };
        let mut details = String::new();
        if let Some(hint) = hint {
            details.push_str(hint);
            details.push('\n');
        }
        details.push_str("Details: ");
        details.push_str(&error.summary());
        CliError::with_details(message, details)
    }
}

/// Client for the Spine API. Every request carries the API key in the
/// `X-API-Key` header and goes to the configured base URL only: redirects
/// are not followed, so the key cannot be forwarded to another host.
pub struct ApiClient {
    agent: ureq::Agent,
    base: Url,
    base_display: String,
    api_key: String,
}

impl ApiClient {
    pub fn new(base_url: &str, api_key: &str) -> Result<Self, CliError> {
        let base = Url::parse(base_url).map_err(|e| {
            CliError::with_details(
                "The Spine base URL is not valid",
                format!("{base_url}: {e}. Check SPINE_BASE_URL."),
            )
        })?;
        ensure_safe_transport(&base).map_err(|reason| {
            CliError::with_details(
                "Refusing to send the API key over an unencrypted connection",
                format!("{reason} Check SPINE_BASE_URL."),
            )
        })?;
        if api_key.is_empty() || !api_key.chars().all(|c| c.is_ascii_graphic()) {
            return Err(CliError::with_details(
                "The API key is not valid",
                "An API key is a single run of printable characters without spaces.",
            ));
        }
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .redirects(0)
            .user_agent(USER_AGENT)
            .build();
        Ok(Self {
            agent,
            base,
            base_display: base_url.to_string(),
            api_key: api_key.to_string(),
        })
    }

    /// `GET` a JSON document. `segments` are path segments below the base
    /// URL; each is percent-encoded.
    pub fn get_json(&self, segments: &[&str], query: &[(&str, &str)]) -> Result<Value, ApiError> {
        let path = display_path(segments);
        let response = self.request("GET", segments, query, None, None)?;
        let body = response.into_string().map_err(|e| ApiError::BadResponse {
            reason: e.to_string(),
            method: "GET",
            path: path.clone(),
        })?;
        serde_json::from_str(&body).map_err(|e| ApiError::BadResponse {
            reason: format!("the body is not JSON ({e})"),
            method: "GET",
            path,
        })
    }

    /// Send a request and read the JSON document it answers with.
    pub fn send_json(
        &self,
        method: &'static str,
        segments: &[&str],
        body: Option<&Value>,
    ) -> Result<Value, ApiError> {
        self.read_json(method, segments, body, None)
    }

    /// Like [`send_json`](Self::send_json), for a request whose answer is written by a model
    /// and may take minutes (a served model's answer in words).
    pub fn send_json_slow(
        &self,
        method: &'static str,
        segments: &[&str],
        body: Option<&Value>,
    ) -> Result<Value, ApiError> {
        self.read_json(method, segments, body, Some(ANSWER_TIMEOUT))
    }

    fn read_json(
        &self,
        method: &'static str,
        segments: &[&str],
        body: Option<&Value>,
        timeout: Option<Duration>,
    ) -> Result<Value, ApiError> {
        let path = display_path(segments);
        let response = self.request(method, segments, &[], body, timeout)?;
        let text = response.into_string().map_err(|e| ApiError::BadResponse {
            reason: e.to_string(),
            method,
            path: path.clone(),
        })?;
        serde_json::from_str(&text).map_err(|e| ApiError::BadResponse {
            reason: format!("the body is not JSON ({e})"),
            method,
            path,
        })
    }

    /// Send a request whose success carries no body worth reading.
    pub fn send(
        &self,
        method: &'static str,
        segments: &[&str],
        body: Option<&Value>,
    ) -> Result<(), ApiError> {
        self.request(method, segments, &[], body, None).map(|_| ())
    }

    fn request(
        &self,
        method: &'static str,
        segments: &[&str],
        query: &[(&str, &str)],
        body: Option<&Value>,
        timeout: Option<Duration>,
    ) -> Result<ureq::Response, ApiError> {
        let path = display_path(segments);
        let mut url = self.base.clone();
        url.path_segments_mut()
            .expect("the base URL was checked to be http(s)")
            .pop_if_empty()
            .extend(segments);
        for (name, value) in query {
            url.query_pairs_mut().append_pair(name, value);
        }
        let body_text = body.map(Value::to_string);
        let is_idempotent_post = matches!(
            segments,
            ["v1", "experiences", _, "files", _, "complete"]
                | ["v1", "experiences", _, "state"]
                | ["v1", "experiences", _, "files"]
        );
        let fast_backoff = self.base.host().is_some_and(|h| match h {
            Host::Domain(d) => d.eq_ignore_ascii_case("localhost"),
            Host::Ipv4(ip) => ip.is_loopback(),
            Host::Ipv6(ip) => ip.is_loopback(),
        });

        for attempt in 0..=MAX_TRANSIENT_RETRIES {
            let mut request = self
                .agent
                .request_url(method, &url)
                .set("X-API-Key", &self.api_key)
                .set("Accept", "application/json");
            if let Some(timeout) = timeout {
                request = request.timeout(timeout);
            }
            let outcome = match body_text.as_deref() {
                Some(text) => request
                    .set("Content-Type", "application/json")
                    .send_string(text),
                None => request.call(),
            };
            let err = match outcome {
                Ok(response) if (200..300).contains(&response.status()) => return Ok(response),
                // With redirects off, a 3xx arrives here as an ordinary response.
                Ok(response) => {
                    return Err(ApiError::Status {
                        status: response.status(),
                        detail: Some(
                            "The server answered with a redirect, which is not followed".into(),
                        ),
                        method,
                        path,
                    })
                }
                Err(ureq::Error::Status(status, response)) => ApiError::Status {
                    status,
                    detail: read_detail(response).filter(|message| {
                        !matches!(
                            segments,
                            [
                                "v1",
                                "tasks"
                                    | "runs"
                                    | "models"
                                    | "chat"
                                    | "projects"
                                    | "experiences"
                                    | "outcomes",
                                ..
                            ]
                        ) || (public_text(message) && !crate::opaque::contains_forbidden(message))
                            || (status == 422 && public_validation_detail(message))
                    }),
                    method,
                    path: path.clone(),
                },
                Err(ureq::Error::Transport(transport)) => {
                    let reason = transport.to_string();
                    if reason.contains("timed out") {
                        ApiError::Timeout {
                            base_url: self.base_display.clone(),
                        }
                    } else {
                        ApiError::Connection {
                            base_url: self.base_display.clone(),
                            reason,
                        }
                    }
                }
            };

            let retryable = match &err {
                ApiError::Status { status, detail, .. } => {
                    let transient_gateway = matches!(*status, 502 | 521 | 522 | 523)
                        || (*status == 503 && detail.is_none());
                    let transient_timeout = matches!(*status, 429 | 504 | 520 | 524);
                    match method {
                        "GET" | "HEAD" | "PUT" | "DELETE" => transient_gateway || transient_timeout,
                        "POST" => transient_gateway || (is_idempotent_post && transient_timeout),
                        _ => false,
                    }
                }
                ApiError::Timeout { .. } => {
                    matches!(method, "GET" | "HEAD" | "PUT" | "DELETE") || is_idempotent_post
                }
                ApiError::Connection { .. } => {
                    matches!(method, "GET" | "HEAD" | "PUT" | "DELETE" | "POST")
                }
                ApiError::BadResponse { .. } => false,
            };
            if attempt < MAX_TRANSIENT_RETRIES && retryable {
                let delay = if fast_backoff {
                    Duration::from_millis(50 * (1u64 << attempt))
                } else {
                    Duration::from_millis(500 * (1u64 << attempt))
                };
                std::thread::sleep(delay);
                continue;
            }
            return Err(err);
        }
        unreachable!("retry loop always returns")
    }
}

/// Client for signed download links. It sends no API key and follows
/// redirects, since such links usually point at a storage service.
#[allow(dead_code)]
pub fn download_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(CONNECT_TIMEOUT)
        .timeout_read(DOWNLOAD_READ_TIMEOUT)
        .user_agent(USER_AGENT)
        .build()
}

/// Client for signed upload links. It sends no API key and refuses redirects
/// so a presigned PUT cannot be forwarded to another host. Uses generous per-I/O
/// timeouts with no short whole-request cap so multi-GB disk streams complete cleanly.
pub fn upload_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(CONNECT_TIMEOUT)
        .timeout_read(DOWNLOAD_READ_TIMEOUT)
        .timeout_write(UPLOAD_WRITE_TIMEOUT)
        .redirects(0)
        .user_agent(USER_AGENT)
        .build()
}

/// Check a download link before fetching it: HTTPS, or HTTP on this machine.
#[cfg_attr(not(test), allow(dead_code))]
pub fn parse_download_url(raw: &str) -> Result<Url, CliError> {
    let url = Url::parse(raw).map_err(|e| {
        CliError::with_details(
            "The server returned a download link that is not a valid URL",
            e.to_string(),
        )
    })?;
    ensure_safe_transport(&url).map_err(|reason| {
        CliError::with_details("Refusing to follow an unencrypted download link", reason)
    })?;
    Ok(url)
}

/// Check an upload link before sending a file to it: HTTPS, or HTTP on this machine.
pub fn parse_upload_url(raw: &str) -> Result<Url, CliError> {
    let url = Url::parse(raw).map_err(|e| {
        CliError::with_details(
            "The server returned an upload link that is not a valid URL",
            e.to_string(),
        )
    })?;
    ensure_safe_transport(&url).map_err(|reason| {
        CliError::with_details("Refusing to upload over an unencrypted link", reason)
    })?;
    Ok(url)
}

/// Check an external provider endpoint before sending credentials or requests to it.
/// Requires HTTPS unless the host is on this machine.
pub fn parse_external_url(raw: &str, label: &str) -> Result<Url, CliError> {
    let url = Url::parse(raw).map_err(|e| {
        CliError::with_details(
            format!("The {label} URL is not valid"),
            format!("{raw}: {e}"),
        )
    })?;
    ensure_safe_transport(&url).map_err(|reason| {
        CliError::with_details(
            format!("Refusing to connect to {label} over an unencrypted link"),
            reason,
        )
    })?;
    Ok(url)
}

/// Client for external data-provider APIs. Redirects are disabled so provider
/// credentials are never forwarded to another host.
pub fn external_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .redirects(0)
        .user_agent(USER_AGENT)
        .build()
}

/// Read a typed value out of a JSON document the server returned.
pub fn decode<T: DeserializeOwned>(value: &Value, what: &str) -> Result<T, CliError> {
    T::deserialize(value).map_err(|e| {
        CliError::with_details(
            "The server returned an unexpected response",
            format!("{what}: {e}"),
        )
    })
}

/// HTTPS is required, except for a server on this machine (local testing).
fn ensure_safe_transport(url: &Url) -> Result<(), String> {
    match url.scheme() {
        "https" => Ok(()),
        "http" if is_loopback(url) => Ok(()),
        "http" => Err(format!(
            "{} uses plain HTTP, which is only allowed for a server on this machine.",
            url.host_str().unwrap_or("the host")
        )),
        other => Err(format!("The scheme '{other}' is not supported; use https.")),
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

fn display_path(segments: &[&str]) -> String {
    format!("/{}", segments.join("/"))
}

/// Operator diagnostics never belong in catalog text or training messages.
pub(crate) fn public_text(text: &str) -> bool {
    let text = icu_normalizer::ComposingNormalizer::new_nfkc().normalize(text);
    !text.trim().is_empty()
        && !text.contains(['/', '\\'])
        && !text.chars().any(char::is_control)
        && safe_words(&text)
}

/// Model prose may include dates, rates and fractions. Keep paths and engine
/// diagnostics out without suppressing a legitimate "2/3" in a recommendation.
#[allow(dead_code)]
pub(crate) fn public_content(text: &str) -> bool {
    let text = icu_normalizer::ComposingNormalizer::new_nfkc().normalize(text);
    !text.contains('\\')
        && !text.to_ascii_lowercase().contains("file://")
        && !text
            .split(|c: char| c.is_whitespace() || ":='\"(`[{<>,|*“‘".contains(c))
            .any(|word| {
                word.starts_with('/')
                    || word.starts_with("~/")
                    || word.starts_with("../")
                    || word.starts_with("./")
            })
        && safe_words(&text)
}

/// Validation error details (HTTP 422) may reference user-facing API fields and
/// safe serving/session constraints while still blocking local paths and internal
/// engine/runtime/architecture terms.
pub(crate) fn public_validation_detail(text: &str) -> bool {
    crate::opaque::is_safe_public_text(text, 500, false)
}

fn safe_words(text: &str) -> bool {
    let text = text.to_lowercase();
    let terms = text.replace(['-', ' '], "_");
    ![
        "experience.cpp",
        "lanes.so",
        "lane.so",
        "review.json",
        "lane_dir",
        "v_trace",
        "all_reduce",
        "allreduce",
        "lane_module",
        "run.yaml",
        "experience.so",
        "spine_engine",
        "gpu_vectorized",
        "cpu_vectorized",
        "max_policy_lag",
        "snapshot_every",
        "promote_score",
        "demote_score",
        "revisit_every",
        "model_rollouts",
        "replay_batches",
        "multi_agent",
        "world_model",
        "world_revision",
        "world_policy",
        "reviewed_lanes",
        "source_sha256",
        "module_sha256",
        "world_mode",
        "policy_network",
    ]
    .iter()
    .any(|word| terms.contains(word))
        && !text
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| {
                matches!(
                    word,
                    "device"
                        | "devices"
                        | "algorithm"
                        | "algorithms"
                        | "optimizer"
                        | "optimizers"
                        | "optimiser"
                        | "optimisers"
                        | "grader"
                        | "simulator"
                        | "harness"
                        | "rollout"
                        | "rollouts"
                        | "precision"
                        | "cuda"
                        | "nvcc"
                        | "nccl"
                        | "nvfp4"
                        | "bf16"
                        | "fp32"
                        | "fp64"
                        | "ppo"
                        | "vtrace"
                        | "mcts"
                        | "adam"
                        | "adamw"
                        | "muon"
                )
            })
}

fn read_detail(response: ureq::Response) -> Option<String> {
    use std::io::Read;
    let mut body = String::new();
    response
        .into_reader()
        .take(MAX_ERROR_BODY)
        .read_to_string(&mut body)
        .ok()?;
    error_detail(&body)
}

/// The message in an error body. Errors come as `{"detail": "..."}`; a
/// list of validation problems (`{"detail": [{"loc": [...], "msg": "..."}]}`)
/// is flattened into one line.
pub fn error_detail(body: &str) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    match value.get("detail")? {
        Value::String(text) => Some(text.clone()),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(validation_item).collect();
            (!parts.is_empty()).then(|| parts.join("; "))
        }
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

fn validation_item(item: &Value) -> String {
    let Some(message) = item.get("msg").and_then(Value::as_str) else {
        return match item {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
    };
    let location: Vec<String> = item
        .get("loc")
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .map(|part| match part {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    if location.is_empty() {
        message.to_string()
    } else {
        format!("{}: {message}", location.join("."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_public_text_hides_policy_metadata() {
        for value in [
            "ｄｅｖｉｃｅ",
            "world-model",
            "all_reduce",
            "run.yaml",
            "reviewed-lanes",
            "lane_module",
            "lane dir",
            "V trace",
            "rollout_precision",
        ] {
            assert!(!public_text(value), "{value}");
        }
        assert!(public_text("How many orders?"));
    }

    #[test]
    fn validation_detail_surfaces_safe_422_while_blocking_internals() {
        assert!(public_validation_detail(
            "This model currently supports the standard latency tier only."
        ));
        assert!(public_validation_detail(
            "Stateful session options and feedback are only supported by stateful models."
        ));
        assert!(!public_validation_detail(
            "Experience Runtime models currently serve on CPU fp32 (standard latency tier) only."
        ));
        assert!(!public_validation_detail(
            "Experience Runtime training requires fp32 precision, not bf16"
        ));
        assert!(!public_validation_detail("Loaded /tmp/lanes.so on cuda"));
        assert!(!public_validation_detail("Failed reading experience.cpp"));
        assert!(!public_validation_detail("Invalid review.json"));
    }

    #[test]
    fn detail_string_is_returned_as_is() {
        assert_eq!(
            error_detail(r#"{"detail": "Invalid API key"}"#).as_deref(),
            Some("Invalid API key")
        );
    }

    #[test]
    fn validation_lists_are_flattened() {
        let body = r#"{"detail": [
            {"loc": ["query", "starting_on"], "msg": "must be on an hour boundary", "type": "value_error"},
            {"loc": ["query", "ending_before"], "msg": "too far"}
        ]}"#;
        assert_eq!(
            error_detail(body).as_deref(),
            Some("query.starting_on: must be on an hour boundary; query.ending_before: too far")
        );
    }

    #[test]
    fn a_refusal_blames_the_credential_only_when_the_server_gives_no_reason() {
        let refused = |detail: Option<&str>| {
            CliError::from(ApiError::Status {
                status: 403,
                detail: detail.map(str::to_string),
                method: "POST",
                path: "/v1/models/m/serve".into(),
            })
        };
        let said = refused(Some("Serving is not open yet."));
        assert_eq!(said.message, "The request was refused");
        let details = said.details.unwrap_or_default();
        assert!(details.contains("Serving is not open yet."), "{details}");
        assert!(!details.contains("credential"), "{details}");
        let silent = refused(None);
        assert_eq!(silent.message, "Permission denied");
        assert!(silent
            .details
            .unwrap_or_default()
            .contains("This credential is not allowed to do that."));
    }

    #[test]
    fn bodies_without_a_detail_give_nothing() {
        assert_eq!(error_detail("<html>bad gateway</html>"), None);
        assert_eq!(error_detail(r#"{"error": "x"}"#), None);
        assert_eq!(error_detail(r#"{"detail": null}"#), None);
    }

    #[test]
    fn plain_http_is_only_accepted_for_this_machine() {
        for ok in [
            "https://api.example.com",
            "http://127.0.0.1:8080",
            "http://localhost:3000/prefix",
            "http://[::1]:9000",
        ] {
            assert!(ApiClient::new(ok, "key").is_ok(), "{ok}");
        }
        for bad in ["http://api.example.com", "http://10.0.0.5:8080", "ftp://x"] {
            let error = ApiClient::new(bad, "key").err().expect(bad);
            assert_eq!(
                error.message,
                "Refusing to send the API key over an unencrypted connection"
            );
        }
    }

    #[test]
    fn keys_that_cannot_be_a_header_value_are_refused() {
        for bad in ["", "two words", "line\nbreak", "tab\tkey"] {
            assert!(ApiClient::new("https://api.example.com", bad).is_err());
        }
    }

    #[test]
    fn download_links_are_checked_too() {
        assert!(parse_download_url("https://storage.example/a?sig=1").is_ok());
        assert!(parse_download_url("http://127.0.0.1:9/a").is_ok());
        assert!(parse_download_url("http://storage.example/a").is_err());
        assert!(parse_download_url("not a url").is_err());
    }

    #[test]
    fn tui_summary_never_leaks_urls_or_ips() {
        let errs = [
            ApiError::Timeout {
                base_url: "https://api.cerebellar.si".into(),
            },
            ApiError::Connection {
                base_url: "http://127.0.0.1:8787".into(),
                reason: "connection refused".into(),
            },
            ApiError::Status {
                status: 502,
                detail: Some("upstream http://10.0.0.5:8000 failed".into()),
                method: "GET",
                path: "/v1/projects".into(),
            },
        ];
        for err in errs {
            let msg = err.tui_summary();
            assert!(!msg.contains("http://"), "{msg}");
            assert!(!msg.contains("https://"), "{msg}");
            assert!(!msg.contains("127.0.0.1"), "{msg}");
            assert!(!msg.contains("10.0.0.5"), "{msg}");
            assert!(!msg.contains("api.cerebellar.si"), "{msg}");
        }
    }

    #[test]
    fn status_errors_become_readable_messages() {
        let error: CliError = ApiError::Status {
            status: 401,
            detail: Some("Invalid API key".into()),
            method: "GET",
            path: "/v1/auth/whoami".into(),
        }
        .into();
        assert_eq!(error.message, "Authentication failed");
        let details = error.details.unwrap();
        assert!(details.contains("Invalid API key (HTTP 401 from GET /v1/auth/whoami)"));
        assert_eq!(error.exit_code, 1);
    }

    #[test]
    fn transient_502_and_504_retry_and_succeed() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);
        let handle = std::thread::spawn(move || {
            for idx in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                hits_bg.fetch_add(1, Ordering::SeqCst);
                let resp = match idx {
                    0 => "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    1 => "HTTP/1.1 504 Gateway Timeout\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    _ => "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}",
                };
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let client = ApiClient::new(&format!("http://{addr}"), "mth_test_key_12345").unwrap();
        let val = client.get_json(&["v1", "health"], &[]).unwrap();
        assert_eq!(val["ok"], true);
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        handle.join().unwrap();
    }
}
