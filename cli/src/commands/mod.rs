//! One module per command group.

pub mod auth;
pub mod billing;
pub mod checkpoint;
pub mod github;
pub mod model;
pub mod run;
pub mod session;
pub mod task;

use std::time::{Duration, Instant};

use crate::config::Settings;
use crate::error::{CliError, Result};
use crate::http::{ApiClient, ApiError};

/// A client for the API, authenticated with the active credential.
pub fn api_client(settings: &Settings) -> Result<ApiClient> {
    let credential = settings.require_credential()?;
    ApiClient::new(&settings.base_url, &credential.key)
}

/// Turn a failed call to the training engine's part of the API into the
/// error the user sees. That part is specified in `docs/api.md` but may not
/// be served yet, so "no such route" gets an explanation.
pub fn engine_error(error: ApiError) -> CliError {
    // A specific message ("Checkpoint not found") comes from the engine
    // itself; a bare "Not Found" is what a server without the route says.
    let unavailable = match &error {
        ApiError::Status {
            status: 404,
            detail,
            ..
        } => detail
            .as_deref()
            .is_none_or(|detail| detail.eq_ignore_ascii_case("not found")),
        ApiError::Status {
            status: 405 | 501, ..
        } => true,
        _ => false,
    };
    let mut error = CliError::from(error);
    if unavailable {
        let note = "Note: this command needs the training engine's part of the Spine API. \
                    If the server does not offer it yet, every such command fails this way.";
        error.details = Some(match error.details {
            Some(details) => format!("{details}\n{note}"),
            None => note.to_string(),
        });
    }
    error
}

/// How long a command waits for a job the server runs in the background.
pub const JOB_WAIT_LIMIT: Duration = Duration::from_secs(15 * 60);

pub enum Poll<T> {
    Ready(T),
    Pending,
}

/// Call `fetch` until it reports a result, sleeping `interval` in between.
/// `on_first_wait` runs once, before the first sleep. Gives up after
/// `limit`.
pub fn poll_until_ready<T>(
    interval: Duration,
    limit: Duration,
    what: &str,
    mut fetch: impl FnMut() -> Result<Poll<T>>,
    on_first_wait: impl FnOnce(),
) -> Result<T> {
    let started = Instant::now();
    let mut on_first_wait = Some(on_first_wait);
    loop {
        if let Poll::Ready(value) = fetch()? {
            return Ok(value);
        }
        if let Some(announce) = on_first_wait.take() {
            announce();
        }
        if started.elapsed() + interval > limit {
            return Err(CliError::with_details(
                format!("Gave up waiting for {what}"),
                format!(
                    "It was not ready after {} seconds. The server may still be working on it; run the command again later.",
                    limit.as_secs()
                ),
            ));
        }
        std::thread::sleep(interval);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polling_returns_the_first_ready_value_and_announces_once() {
        let mut calls = 0;
        let mut announced = 0;
        let value = poll_until_ready(
            Duration::from_millis(1),
            Duration::from_secs(5),
            "the job",
            || {
                calls += 1;
                Ok(if calls < 3 {
                    Poll::Pending
                } else {
                    Poll::Ready(calls)
                })
            },
            || announced += 1,
        )
        .unwrap();
        assert_eq!(value, 3);
        assert_eq!(announced, 1);
    }

    #[test]
    fn polling_gives_up_at_the_limit() {
        let error = poll_until_ready(
            Duration::from_millis(5),
            Duration::from_millis(12),
            "the job",
            || Ok(Poll::<()>::Pending),
            || {},
        )
        .unwrap_err();
        assert_eq!(error.message, "Gave up waiting for the job");
    }

    #[test]
    fn a_missing_route_gets_the_engine_note() {
        let error = engine_error(ApiError::Status {
            status: 404,
            detail: Some("Not Found".into()),
            method: "GET",
            path: "/v1/checkpoints".into(),
        });
        assert_eq!(error.message, "Not found");
        assert!(error.details.unwrap().contains("training engine"));
        // The engine's own "not found" answers are left as they are.
        let error = engine_error(ApiError::Status {
            status: 404,
            detail: Some("Checkpoint not found".into()),
            method: "GET",
            path: "/v1/training_runs/r/checkpoints/weights/1".into(),
        });
        assert!(!error.details.unwrap().contains("training engine"));
        let error = engine_error(ApiError::Status {
            status: 401,
            detail: None,
            method: "GET",
            path: "/v1/checkpoints".into(),
        });
        assert!(!error.details.unwrap().contains("training engine"));
    }
}
