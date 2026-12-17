//! End-to-end tests: the built `spine` binary against the mock server.

mod support;

use serde_json::{json, Value};
use support::mock::{self, VALID_KEY};
use support::{read, Sandbox};

// ---------------------------------------------------------------- auth login

#[test]
fn login_checks_the_key_and_stores_it_as_the_default() {
    let sandbox = Sandbox::new().env("SPINE_CONSOLE_URL", "https://console.example/");
    let outcome = sandbox
        .run_with_input(&["auth", "login"], &format!("{VALID_KEY}\n"))
        .success();

    // The console link names a key after this machine.
    let first_line = outcome.stdout.lines().next().unwrap();
    assert!(
        first_line.starts_with(
            "Create an API key: https://console.example/platform/keys/new?name=spine-cli"
        ),
        "{first_line}"
    );
    assert!(outcome.stdout.contains(
        "Logged in as ada@example.com (Example Lab). Stored API key 'spine-cli-mock' as the default credential."
    ));
    assert!(outcome.stderr.contains("Paste your API key: "));
    // The key itself is never printed.
    assert!(!outcome.stdout.contains(VALID_KEY));
    assert!(!outcome.stderr.contains(VALID_KEY));

    // It was verified with the key itself.
    let requests = sandbox.server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].target, "/v1/auth/apikey/me");
    assert_eq!(requests[0].api_key.as_deref(), Some(VALID_KEY));

    let stored: Value = serde_json::from_str(&read(&sandbox.credentials_file())).unwrap();
    assert_eq!(
        stored,
        json!({
            "version": 1,
            "default": mock::KEY_ID,
            "keys": {
                mock::KEY_ID: {
                    "type": "manual",
                    "key": VALID_KEY,
                    "name": "spine-cli-mock",
                    "note": "Created for the mock server",
                    "details": {
                        "org_details": {"id": mock::ORG_ID, "name": "Example Lab"},
                        "user_details": {"id": mock::USER_ID, "email": "ada@example.com"}
                    }
                }
            }
        })
    );
}

#[cfg(unix)]
#[test]
fn login_keeps_the_credentials_private_to_the_owner() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::logged_in();
    let file = sandbox.credentials_file();
    let mode =
        |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&file), 0o600);
    assert_eq!(mode(file.parent().unwrap()), 0o700);
}

#[test]
fn login_refuses_when_a_default_credential_is_stored() {
    let sandbox = Sandbox::logged_in();
    let before = read(&sandbox.credentials_file());
    let outcome = sandbox
        .run_with_input(&["auth", "login"], "another-key\n")
        .failure(1);
    assert_eq!(
        outcome.stderr,
        "Error: Already logged in\nRun 'spine auth logout' before logging in again.\n"
    );
    assert_eq!(read(&sandbox.credentials_file()), before);
    // The refusal comes before any request.
    assert_eq!(sandbox.server.requests().len(), 1);
}

#[test]
fn login_with_an_empty_key_stores_nothing() {
    let sandbox = Sandbox::new();
    for input in ["\n", "   \n", ""] {
        let outcome = sandbox.run_with_input(&["auth", "login"], input).failure(1);
        assert!(outcome
            .stderr
            .contains("Error: The API key must not be empty"));
    }
    assert!(!sandbox.credentials_file().exists());
    assert!(sandbox.server.requests().is_empty());
}

#[test]
fn login_with_a_rejected_key_stores_nothing() {
    let sandbox = Sandbox::new();
    let outcome = sandbox
        .run_with_input(&["auth", "login"], "not-the-key\n")
        .failure(1);
    assert!(outcome.stderr.contains(
        "Error: Could not validate the API key\nInvalid API key (HTTP 401 from GET /v1/auth/apikey/me)"
    ));
    assert!(!outcome.stderr.contains("not-the-key"));
    assert!(!sandbox.credentials_file().exists());
}

#[test]
fn login_accepts_a_key_with_surrounding_whitespace_and_crlf() {
    let sandbox = Sandbox::new();
    sandbox
        .run_with_input(&["auth", "login"], &format!("  {VALID_KEY}  \r\n"))
        .success();
    let stored: Value = serde_json::from_str(&read(&sandbox.credentials_file())).unwrap();
    assert_eq!(stored["keys"][mock::KEY_ID]["key"], VALID_KEY);
}

// --------------------------------------------------------------- auth logout

#[test]
fn logout_removes_the_credential_and_leaves_the_key_active() {
    let sandbox = Sandbox::logged_in().env("SPINE_CONSOLE_URL", "https://console.example");
    let outcome = sandbox.run(&["auth", "logout"]).success();
    assert_eq!(
        outcome.stdout,
        format!(
            "Removed credential 'spine-cli-mock'. The API key is still active.\n\
             API key ID: {}\n\
             API key organization: Example Lab\n\
             Delete the API key here: https://console.example/platform/keys\n",
            mock::KEY_ID
        )
    );
    // Nothing was sent to the server, and the key still works.
    assert!(sandbox
        .server
        .calls("/v1/auth/apikey/me")
        .iter()
        .all(|c| c.starts_with("GET")));
    let stored: Value = serde_json::from_str(&read(&sandbox.credentials_file())).unwrap();
    assert_eq!(stored, json!({"version": 1, "keys": {}}));

    let again = sandbox.run(&["auth", "logout"]).failure(1);
    assert!(again
        .stderr
        .contains("Error: No default credential is stored"));
}

#[test]
fn logout_with_revoke_also_revokes_the_key_on_the_server() {
    let sandbox = Sandbox::logged_in();
    let outcome = sandbox.run(&["auth", "logout", "--revoke"]).success();
    assert_eq!(
        outcome.stdout,
        "Removed credential 'spine-cli-mock' and revoked its API key on the server.\n"
    );
    let calls = sandbox.server.calls("/v1/auth/apikey/me");
    assert_eq!(calls.last().unwrap(), "DELETE /v1/auth/apikey/me");
    assert!(sandbox.server.state().revoked_keys.contains(VALID_KEY));
}

#[test]
fn logout_removes_the_local_credential_even_when_revoking_fails() {
    let sandbox = Sandbox::logged_in();
    sandbox
        .server
        .state()
        .revoked_keys
        .insert(VALID_KEY.to_string());
    let outcome = sandbox.run(&["auth", "logout", "--revoke"]).failure(1);
    assert!(outcome
        .stderr
        .contains("Error: Could not revoke the API key on the server"));
    assert!(outcome.stderr.contains("Removed the local credential."));
    assert!(outcome.stderr.contains("API key name: spine-cli-mock"));
    assert!(outcome.stderr.contains("/platform/keys"));
    let stored: Value = serde_json::from_str(&read(&sandbox.credentials_file())).unwrap();
    assert_eq!(stored["keys"], json!({}));
}

#[test]
fn logout_revokes_a_key_that_was_minted_for_this_machine() {
    let sandbox = Sandbox::new();
    std::fs::create_dir_all(sandbox.credentials_file().parent().unwrap()).unwrap();
    std::fs::write(
        sandbox.credentials_file(),
        json!({
            "version": 1,
            "default": "generated-1",
            "keys": {"generated-1": {"type": "generated", "key": VALID_KEY, "name": "minted"}}
        })
        .to_string(),
    )
    .unwrap();
    let outcome = sandbox.run(&["auth", "logout"]).success();
    assert!(outcome.stdout.contains("revoked its API key on the server"));
    assert_eq!(
        sandbox.server.calls("/v1/auth"),
        ["DELETE /v1/auth/apikey/me"]
    );
}

// --------------------------------------------------------------- auth status

#[test]
fn status_reports_credentials_and_access() {
    let sandbox = Sandbox::logged_in();
    let outcome = sandbox.run(&["auth", "status"]).success();
    assert_eq!(
        outcome.stdout,
        "Credentials available: yes\nSpine accessible: yes\n"
    );
}

#[test]
fn status_fails_without_credentials() {
    let sandbox = Sandbox::new();
    let outcome = sandbox.run(&["auth", "status"]).failure(1);
    assert_eq!(outcome.stdout, "Credentials available: no\n");
    assert_eq!(
        outcome.stderr,
        "Error: No Spine credentials are available\nRun 'spine auth login' or set SPINE_API_KEY.\n"
    );
    assert!(sandbox.server.requests().is_empty());
}

#[test]
fn status_fails_when_the_server_rejects_the_credential() {
    let sandbox = Sandbox::logged_in();
    sandbox
        .server
        .state()
        .revoked_keys
        .insert(VALID_KEY.to_string());
    let outcome = sandbox.run(&["auth", "status"]).failure(1);
    assert_eq!(
        outcome.stdout,
        "Credentials available: yes\nSpine accessible: no\n"
    );
    assert!(outcome.stderr.starts_with("Error: Authentication failed\n"));
    assert!(outcome
        .stderr
        .contains("Invalid API key (HTTP 401 from GET /v1/auth/whoami)"));
}

#[test]
fn status_fails_when_the_server_cannot_be_reached() {
    // A port nothing listens on.
    let sandbox = Sandbox::new()
        .env("SPINE_API_KEY", VALID_KEY)
        .env("SPINE_BASE_URL", "http://127.0.0.1:9");
    let outcome = sandbox.run(&["auth", "status"]).failure(1);
    assert_eq!(
        outcome.stdout,
        "Credentials available: yes\nSpine accessible: no\n"
    );
    assert!(outcome
        .stderr
        .starts_with("Error: Could not connect to Spine\n"));
}

#[test]
fn status_reports_an_unreadable_credentials_file() {
    let sandbox = Sandbox::new();
    std::fs::create_dir_all(sandbox.credentials_file().parent().unwrap()).unwrap();
    std::fs::write(sandbox.credentials_file(), "{broken").unwrap();
    let outcome = sandbox.run(&["auth", "status"]).failure(1);
    assert_eq!(outcome.stdout, "Credentials available: no\n");
    assert!(outcome
        .stderr
        .starts_with("Error: The credentials file is not valid\n"));
}

#[test]
fn the_environment_key_takes_precedence_over_the_stored_one() {
    // The stored key is valid; the environment key is not. The environment wins.
    let sandbox = Sandbox::logged_in().env("SPINE_API_KEY", "key-from-the-environment");
    sandbox.run(&["auth", "status"]).failure(1);
    let last = sandbox.server.requests().pop().unwrap();
    assert_eq!(last.api_key.as_deref(), Some("key-from-the-environment"));

    // And an empty variable counts as unset.
    let sandbox = Sandbox::logged_in().env("SPINE_API_KEY", "");
    sandbox.run(&["auth", "status"]).success();
}

#[test]
fn the_environment_key_alone_is_enough() {
    let sandbox = Sandbox::new().env("SPINE_API_KEY", VALID_KEY);
    sandbox.run(&["auth", "status"]).success();
    assert!(!sandbox.credentials_file().exists());
}

#[test]
fn the_credentials_file_can_be_moved_with_a_variable() {
    let sandbox = Sandbox::new();
    let elsewhere = sandbox.path("elsewhere/creds.json");
    let sandbox = sandbox.env("SPINE_CREDENTIALS_FILE", elsewhere.to_str().unwrap());
    sandbox
        .run_with_input(&["auth", "login"], &format!("{VALID_KEY}\n"))
        .success();
    assert!(elsewhere.exists());
    assert!(!sandbox.credentials_file().exists());
    sandbox.run(&["auth", "status"]).success();
}

// --------------------------------------------------------------- auth whoami

#[test]
fn whoami_prints_a_table() {
    let sandbox = Sandbox::logged_in();
    let outcome = sandbox.run(&["auth", "whoami"]).success();
    for expected in [
        "Property",
        "Value",
        "Email",
        "ada@example.com",
        "User ID",
        mock::USER_ID,
        "Organization",
        "Example Lab",
        "Organization ID",
        mock::ORG_ID,
    ] {
        assert!(outcome.stdout.contains(expected), "{}", outcome.stdout);
    }
}

#[test]
fn whoami_prints_the_server_response_as_json() {
    let sandbox = Sandbox::logged_in();
    let expected = json!({
        "email": "ada@example.com",
        "user_id": mock::USER_ID,
        "org_id": mock::ORG_ID,
        "org_name": "Example Lab"
    });
    assert_eq!(
        sandbox
            .run(&["-f", "json", "auth", "whoami"])
            .success()
            .json(),
        expected
    );
    assert_eq!(
        sandbox
            .run(&["auth", "whoami", "--format", "json"])
            .success()
            .json(),
        expected
    );
}

#[test]
fn commands_that_need_a_credential_say_so() {
    let sandbox = Sandbox::new();
    for arguments in [
        vec!["auth", "whoami"],
        vec!["billing", "balance"],
        vec!["checkpoint", "list"],
        vec!["session", "export-trace", "sess-1"],
    ] {
        let outcome = sandbox.run(&arguments).failure(1);
        assert!(
            outcome
                .stderr
                .starts_with("Error: No Spine credentials are available\n"),
            "{arguments:?}: {}",
            outcome.stderr
        );
    }
    assert!(sandbox.server.requests().is_empty());
}

// ------------------------------------------------------------------- billing

#[test]
fn balance_in_both_formats() {
    let sandbox = Sandbox::logged_in();
    let table = sandbox.run(&["billing", "balance"]).success();
    assert!(table.stdout.contains("Balance"));
    assert!(table.stdout.contains("125.50 USD"));
    assert_eq!(
        sandbox
            .run(&["billing", "balance", "-f", "json"])
            .success()
            .json(),
        json!({"currency": "USD", "balance_micros": 125_500_000, "balance_usd": "125.50"})
    );
}

#[test]
fn prices_in_both_formats() {
    let sandbox = Sandbox::logged_in();
    let table = sandbox.run(&["billing", "prices"]).success();
    assert!(table.stdout.starts_with("3 GPU price(s)\n"));
    for expected in ["mock-gpu-large", "2.50", "mock-gpu-retired", "0.75", "no"] {
        assert!(table.stdout.contains(expected), "{}", table.stdout);
    }
    let document = sandbox
        .run(&["billing", "prices", "-f", "json"])
        .success()
        .json();
    assert_eq!(document["prices"].as_array().unwrap().len(), 3);
    assert_eq!(document["prices"][0]["usd_micros_per_gpu_hour"], 2_500_000);
}

#[test]
fn usage_table_lists_the_rows_and_a_total() {
    let sandbox = Sandbox::logged_in();
    let outcome = sandbox
        .run(&["billing", "usage", "2026-12-01", "2026-12-02T00:00:00Z"])
        .success();
    assert!(outcome
        .stdout
        .starts_with("3 hourly usage row(s) from 2026-12-01T00:00:00Z to 2026-12-02T00:00:00Z\n"));
    for expected in [
        "2026-12-01T00:00:00Z",
        "2026-12-01T01:00:00Z",
        "training",
        "sampling",
        "mock-gpu-large",
        "sess-0001",
        "ada@example.com",
        "0.500000",
        "1.250000",
    ] {
        assert!(outcome.stdout.contains(expected), "{}", outcome.stdout);
    }
    assert!(outcome
        .stdout
        .ends_with("Total: 1.75 GPU-hours, 4.00 USD\n"));
    // The window went out normalised, in the query string.
    assert_eq!(
        sandbox.server.calls("/v1/billing/usage"),
        ["GET /v1/billing/usage?starting_on=2026-12-01T00%3A00%3A00Z&ending_before=2026-12-02T00%3A00%3A00Z"]
    );
}

#[test]
fn usage_json_is_the_server_response() {
    let sandbox = Sandbox::logged_in();
    let document = sandbox
        .run(&[
            "-f",
            "json",
            "billing",
            "usage",
            "2026-12-01T00:00:00Z",
            "2026-12-01T02:00:00Z",
        ])
        .success()
        .json();
    assert_eq!(document["starting_on"], "2026-12-01T00:00:00Z");
    assert_eq!(document["ending_before"], "2026-12-01T02:00:00Z");
    let rows = document["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["gpu_milliseconds"], 3_600_000);
    assert_eq!(rows[2]["base_model"], Value::Null);
    assert_eq!(rows[2]["cost_usd"], "0.250000");
}

#[test]
fn usage_csv_goes_to_standard_output_or_a_file() {
    let sandbox = Sandbox::logged_in();
    let expected = format!(
        "hour,usage_type,gpu_type,base_model,session_id,user_id,user_email,gpu_milliseconds,gpu_hours,usd_per_gpu_hour,cost_micros,cost_usd\n\
         2026-12-01T00:00:00Z,training,mock-gpu-large,example/base-model,sess-0001,{user},ada@example.com,3600000,1.000000,2.50,2500000,2.500000\n\
         2026-12-01T01:00:00Z,training,mock-gpu-large,example/base-model,sess-0001,{user},ada@example.com,1800000,0.500000,2.50,1250000,1.250000\n\
         2026-12-01T01:00:00Z,sampling,mock-gpu-small,,,{user},ada@example.com,900000,0.250000,1.00,250000,0.250000\n",
        user = mock::USER_ID
    );
    let to_stdout = sandbox
        .run(&["billing", "usage", "2026-12-01", "2026-12-02", "--csv", "-"])
        .success();
    assert_eq!(to_stdout.stdout, expected);

    let to_file = sandbox
        .run(&[
            "billing",
            "usage",
            "2026-12-01",
            "2026-12-02",
            "--csv",
            "usage.csv",
        ])
        .success();
    assert_eq!(to_file.stdout, "");
    assert_eq!(to_file.stderr, "Wrote 3 row(s) to usage.csv\n");
    assert_eq!(read(&sandbox.path("usage.csv")), expected);
}

#[test]
fn usage_with_no_rows_says_so() {
    let sandbox = Sandbox::logged_in();
    sandbox.server.state().usage_is_empty = true;
    let outcome = sandbox
        .run(&["billing", "usage", "2026-12-01", "2026-12-02"])
        .success();
    assert_eq!(outcome.stdout, "No billing usage in this window\n");
}

#[test]
fn usage_checks_the_window_before_asking_the_server() {
    let sandbox = Sandbox::logged_in();
    let cases = [
        (["yesterday", "2026-12-02"], "Error: Invalid STARTING_ON"),
        (
            ["2026-12-01T00:30:00Z", "2026-12-02"],
            "Error: Invalid STARTING_ON",
        ),
        (
            ["2026-12-01", "2026-12-02T10:00:01Z"],
            "Error: Invalid ENDING_BEFORE",
        ),
        (["2026-12-02", "2026-12-01"], "Error: Invalid usage window"),
        (["2026-12-01", "2026-12-16"], "Error: Invalid usage window"),
    ];
    for (window, message) in cases {
        let outcome = sandbox
            .run(&["billing", "usage", window[0], window[1]])
            .failure(1);
        assert!(
            outcome.stderr.starts_with(message),
            "{window:?}: {}",
            outcome.stderr
        );
    }
    assert!(sandbox.server.calls("/v1/billing").is_empty());
}

#[test]
fn checkpoint_storage_in_all_formats() {
    let sandbox = Sandbox::logged_in();
    let table = sandbox.run(&["billing", "checkpoint-storage"]).success();
    assert!(table
        .stdout
        .starts_with("Checkpoint storage as of 2026-12-10 12:00:00 UTC\n"));
    assert!(table.stdout.contains("ada@example.com"));
    assert!(table
        .stdout
        .ends_with("Total: 4 checkpoint(s), 125.0 MiB\n"));

    let document = sandbox
        .run(&["billing", "checkpoint-storage", "-f", "json"])
        .success()
        .json();
    assert_eq!(document["rows"][0]["checkpoint_count"], 4);
    assert_eq!(document["rows"][0]["size_bytes"], 131_073_536u64);

    let csv = sandbox
        .run(&["billing", "checkpoint-storage", "--csv", "-"])
        .success();
    assert_eq!(
        csv.stdout,
        format!(
            "user_id,user_email,checkpoint_count,size_bytes\n{},ada@example.com,4,131073536\n",
            mock::USER_ID
        )
    );
}

// --------------------------------------------------------------- checkpoints

#[test]
fn checkpoint_list_shows_all_runs_newest_first() {
    let sandbox = Sandbox::logged_in();
    let outcome = sandbox.run(&["checkpoint", "list"]).success();
    assert!(outcome.stdout.starts_with("4 checkpoint(s)\n"));
    let newest = outcome
        .stdout
        .find("spine://run-b/sampler_weights/final")
        .unwrap();
    let oldest = outcome.stdout.find("spine://run-a/weights/0001").unwrap();
    assert!(newest < oldest);
    for expected in [
        "Checkpoint ID",
        "Type",
        "Size",
        "Public",
        "Created",
        "Expires",
        "Path",
        "50.0 MiB",
        "1.5 KiB",
        "2026-12-05 08:30:00 UTC",
        "never",
        "sampler",
    ] {
        assert!(outcome.stdout.contains(expected), "{}", outcome.stdout);
    }
    assert_eq!(
        sandbox.server.calls("/v1/checkpoints"),
        ["GET /v1/checkpoints?limit=20&offset=0"]
    );
}

#[test]
fn checkpoint_list_for_one_run() {
    let sandbox = Sandbox::logged_in();
    let outcome = sandbox
        .run(&["checkpoint", "list", "--run-id", "run-a"])
        .success();
    assert!(outcome
        .stdout
        .starts_with("3 checkpoint(s) for run run-a\n"));
    assert!(!outcome.stdout.contains("run-b"));

    let document = sandbox
        .run(&["checkpoint", "list", "--run-id", "run-a", "-f", "json"])
        .success()
        .json();
    assert_eq!(document["run_id"], "run-a");
    assert_eq!(document["checkpoints"].as_array().unwrap().len(), 3);
    assert_eq!(
        document["checkpoints"][0]["spine_path"],
        "spine://run-a/weights/0001"
    );
}

#[test]
fn checkpoint_list_pages_through_everything_when_asked() {
    let sandbox = Sandbox::logged_in();
    sandbox.server.state().generate_checkpoints(2345);

    let limited = sandbox
        .run(&["checkpoint", "list", "--limit", "5"])
        .success();
    assert!(limited.stdout.starts_with(
        "5 checkpoint(s) (2340 more not shown; raise --limit, or use --limit 0 for all)\n"
    ));

    let all = sandbox
        .run(&["checkpoint", "list", "--limit", "0", "-f", "json"])
        .success()
        .json();
    assert_eq!(all["total_count"], 2345);
    assert_eq!(all["checkpoints"].as_array().unwrap().len(), 2345);
    let calls = sandbox.server.calls("/v1/checkpoints");
    assert_eq!(
        &calls[1..],
        [
            "GET /v1/checkpoints?limit=1000&offset=0",
            "GET /v1/checkpoints?limit=1000&offset=1000",
            "GET /v1/checkpoints?limit=345&offset=2000",
        ]
    );
}

#[test]
fn checkpoint_list_with_nothing_stored() {
    let sandbox = Sandbox::logged_in();
    sandbox.server.state().checkpoints.clear();
    let outcome = sandbox.run(&["checkpoint", "list"]).success();
    assert_eq!(outcome.stdout, "No checkpoints found\n");
}

#[test]
fn checkpoint_info_in_both_formats() {
    let sandbox = Sandbox::logged_in();
    let table = sandbox
        .run(&["checkpoint", "info", "spine://run-a/sampler_weights/final"])
        .success();
    assert!(table
        .stdout
        .starts_with("Checkpoint: sampler_weights/final\n"));
    for expected in [
        "spine://run-a/sampler_weights/final",
        "sampler",
        "run-a",
        "example/base-model",
        "25.0 MiB",
        "2026-12-03 10:00:00 UTC",
        "never",
    ] {
        assert!(table.stdout.contains(expected), "{}", table.stdout);
    }
    let document = sandbox
        .run(&[
            "checkpoint",
            "info",
            "spine://run-a/sampler_weights/final",
            "-f",
            "json",
        ])
        .success()
        .json();
    assert_eq!(document["checkpoint_type"], "sampler");
    assert_eq!(document["base_model"], "example/base-model");
}

#[test]
fn checkpoint_paths_are_checked_before_any_request() {
    let sandbox = Sandbox::logged_in();
    for arguments in [
        vec!["checkpoint", "info", "run-a/weights/0001"],
        vec!["checkpoint", "publish", "spine://run-a/other/0001"],
        vec![
            "checkpoint",
            "delete",
            "-y",
            "spine://run-a/weights/0001",
            "nonsense",
        ],
        vec!["checkpoint", "download", "spine://run-a/weights/../x"],
        vec!["checkpoint", "set-ttl", "spine://run-a/weights", "--remove"],
    ] {
        let outcome = sandbox.run(&arguments).failure(1);
        assert!(
            outcome
                .stderr
                .starts_with("Error: Invalid checkpoint path: "),
            "{arguments:?}"
        );
        assert!(outcome.stderr.contains("spine://<run-id>/weights/<name>"));
    }
    assert!(sandbox.server.calls("/v1/training_runs").is_empty());
    assert_eq!(sandbox.server.state().checkpoints.len(), 4);
}

#[test]
fn a_missing_checkpoint_is_reported_with_the_server_message() {
    let sandbox = Sandbox::logged_in();
    let outcome = sandbox
        .run(&["checkpoint", "info", "spine://run-a/weights/9999"])
        .failure(1);
    assert!(outcome.stderr.starts_with("Error: Not found\n"));
    assert!(outcome.stderr.contains(
        "Checkpoint not found (HTTP 404 from GET /v1/training_runs/run-a/checkpoints/weights/9999)"
    ));
    assert!(!outcome.stderr.contains("training engine"));
}

#[test]
fn a_server_without_the_engine_routes_gets_an_explanation() {
    let sandbox = Sandbox::logged_in();
    sandbox.server.state().engine_available = false;
    for arguments in [
        vec!["checkpoint", "list"],
        vec!["session", "export-trace", "sess-1", "--url-only"],
        vec!["billing", "checkpoint-storage"],
    ] {
        let outcome = sandbox.run(&arguments).failure(1);
        assert!(
            outcome.stderr.starts_with("Error: Not found\n"),
            "{arguments:?}"
        );
        assert!(outcome
            .stderr
            .contains("needs the training engine's part of the Spine API"));
    }
    // The account side is unaffected.
    sandbox.run(&["billing", "balance"]).success();
}

#[test]
fn publish_and_unpublish_change_the_checkpoint() {
    let sandbox = Sandbox::logged_in();
    let path = "spine://run-a/weights/0001";
    let is_public = |sandbox: &Sandbox| {
        sandbox
            .run(&["checkpoint", "info", path, "-f", "json"])
            .success()
            .json()["public"]
            .as_bool()
            .unwrap()
    };
    let outcome = sandbox.run(&["checkpoint", "publish", path]).success();
    assert!(outcome
        .stdout
        .starts_with("Published spine://run-a/weights/0001."));
    assert!(is_public(&sandbox));
    assert_eq!(
        sandbox
            .run(&["checkpoint", "unpublish", path, "-f", "json"])
            .success()
            .json(),
        json!({"spine_path": path, "public": false})
    );
    assert!(!is_public(&sandbox));
    let calls = sandbox
        .server
        .calls("/v1/training_runs/run-a/checkpoints/weights/0001/publish");
    assert_eq!(
        calls,
        [
            "POST /v1/training_runs/run-a/checkpoints/weights/0001/publish",
            "DELETE /v1/training_runs/run-a/checkpoints/weights/0001/publish"
        ]
    );
}

#[test]
fn set_ttl_sets_and_removes_the_expiry() {
    let sandbox = Sandbox::logged_in();
    let path = "spine://run-a/weights/0002";
    let expires = |sandbox: &Sandbox| {
        sandbox
            .run(&["checkpoint", "info", path, "-f", "json"])
            .success()
            .json()["expires_at"]
            .clone()
    };
    let outcome = sandbox
        .run(&["checkpoint", "set-ttl", path, "--ttl", "7200"])
        .success();
    assert_eq!(
        outcome.stdout,
        format!("{path} now expires 7200 seconds from now.\n")
    );
    assert!(expires(&sandbox).is_string());
    let sent = sandbox
        .server
        .requests()
        .into_iter()
        .find(|request| request.method == "PUT")
        .unwrap();
    assert_eq!(
        sent.target,
        "/v1/training_runs/run-a/checkpoints/weights/0002/ttl"
    );
    assert_eq!(
        serde_json::from_str::<Value>(&sent.body).unwrap(),
        json!({"ttl_seconds": 7200})
    );

    let outcome = sandbox
        .run(&["checkpoint", "set-ttl", path, "--remove"])
        .success();
    assert_eq!(outcome.stdout, format!("{path} no longer expires.\n"));
    assert_eq!(expires(&sandbox), Value::Null);
}

#[test]
fn a_ttl_the_server_refuses_is_reported() {
    let sandbox = Sandbox::logged_in();
    let outcome = sandbox
        .run(&[
            "checkpoint",
            "set-ttl",
            "spine://run-a/weights/0002",
            "--ttl",
            "5",
        ])
        .failure(1);
    assert!(outcome
        .stderr
        .starts_with("Error: The server rejected the input\n"));
    assert!(outcome
        .stderr
        .contains("ttl_seconds must be between 3600 and 315360000"));
}

#[test]
fn set_ttl_needs_one_of_ttl_and_remove() {
    let sandbox = Sandbox::logged_in();
    sandbox
        .run(&["checkpoint", "set-ttl", "spine://run-a/weights/0002"])
        .failure(2);
    sandbox
        .run(&[
            "checkpoint",
            "set-ttl",
            "spine://run-a/weights/0002",
            "--ttl",
            "3600",
            "--remove",
        ])
        .failure(2);
}

#[test]
fn delete_by_path_asks_first() {
    let sandbox = Sandbox::logged_in();
    let path = "spine://run-a/weights/0001";

    let declined = sandbox
        .run_with_input(&["checkpoint", "delete", path], "n\n")
        .success();
    assert!(declined.stderr.contains("Will delete 1 checkpoint(s):"));
    assert!(declined
        .stderr
        .contains("This is permanent and cannot be undone."));
    assert!(declined.stderr.contains("Nothing was deleted."));
    assert_eq!(sandbox.server.state().checkpoints.len(), 4);

    // No answer at all (end of input) is a no.
    sandbox
        .run_with_input(&["checkpoint", "delete", path], "")
        .success();
    assert_eq!(sandbox.server.state().checkpoints.len(), 4);

    let confirmed = sandbox
        .run_with_input(&["checkpoint", "delete", path], "y\n")
        .success();
    assert_eq!(confirmed.stdout, "Deleted 1 checkpoint(s)\n");
    assert_eq!(sandbox.server.state().checkpoints.len(), 3);
}

#[test]
fn delete_by_run_with_filters() {
    let sandbox = Sandbox::logged_in();
    let outcome = sandbox
        .run(&[
            "checkpoint",
            "delete",
            "--run-id",
            "run-a",
            "--type",
            "weights",
            "--before",
            "2026-12-02",
            "-y",
        ])
        .success();
    assert_eq!(outcome.stdout, "Deleted 1 checkpoint(s)\n");
    let remaining: Vec<String> = sandbox
        .server
        .state()
        .checkpoints
        .iter()
        .map(|checkpoint| checkpoint["spine_path"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        remaining,
        [
            "spine://run-a/weights/0002",
            "spine://run-a/sampler_weights/final",
            "spine://run-b/sampler_weights/final"
        ]
    );

    let nothing = sandbox
        .run(&[
            "checkpoint",
            "delete",
            "--run-id",
            "run-a",
            "--after",
            "2027-01-01",
            "-y",
        ])
        .success();
    assert_eq!(nothing.stdout, "No checkpoints of run run-a match.\n");
}

#[test]
fn delete_by_run_lists_what_it_will_delete() {
    let sandbox = Sandbox::logged_in();
    let outcome = sandbox
        .run_with_input(&["checkpoint", "delete", "--run-id", "run-a"], "yes\n")
        .success();
    assert!(outcome.stderr.contains("Will delete 3 checkpoint(s):"));
    assert!(outcome
        .stderr
        .contains("  - spine://run-a/weights/0001 (50.0 MiB, created 2026-12-01 10:00:00 UTC)"));
    assert_eq!(outcome.stdout, "Deleted 3 checkpoint(s)\n");
    assert_eq!(sandbox.server.state().checkpoints.len(), 1);
}

#[test]
fn delete_reports_partial_failure_and_exits_with_an_error() {
    let sandbox = Sandbox::logged_in();
    sandbox
        .server
        .state()
        .failing_deletes
        .insert("spine://run-a/weights/0002".to_string());
    let outcome = sandbox
        .run(&[
            "checkpoint",
            "delete",
            "-y",
            "-f",
            "json",
            "spine://run-a/weights/0001",
            "spine://run-a/weights/0002",
        ])
        .failure(1);
    assert_eq!(
        outcome.json(),
        json!({
            "deleted_count": 1,
            "failed": [{
                "spine_path": "spine://run-a/weights/0002",
                "error": "Storage is unavailable (HTTP 500 from DELETE /v1/training_runs/run-a/checkpoints/weights/0002)"
            }]
        })
    );
    assert_eq!(
        outcome.stderr,
        "Error: 1 of 2 checkpoint(s) could not be deleted\n"
    );
}

#[test]
fn delete_argument_rules() {
    let sandbox = Sandbox::logged_in();
    sandbox.run(&["checkpoint", "delete"]).failure(2);
    sandbox
        .run(&[
            "checkpoint",
            "delete",
            "spine://run-a/weights/0001",
            "--run-id",
            "run-a",
        ])
        .failure(2);
    sandbox
        .run(&[
            "checkpoint",
            "delete",
            "spine://run-a/weights/0001",
            "--before",
            "2026-01-01",
        ])
        .failure(2);
    let outcome = sandbox
        .run(&[
            "checkpoint",
            "delete",
            "--run-id",
            "run-a",
            "--before",
            "soon",
            "-y",
        ])
        .failure(1);
    assert!(outcome.stderr.starts_with("Error: Invalid --before\n"));
    assert_eq!(sandbox.server.state().checkpoints.len(), 4);
}

#[test]
fn download_fetches_every_file_without_sending_the_key_to_the_links() {
    let sandbox = Sandbox::logged_in();
    sandbox.server.state().pending_answers = 2;
    let outcome = sandbox
        .run(&["checkpoint", "download", "spine://run-a/weights/0001"])
        .success();
    assert!(outcome
        .stderr
        .contains("Preparing spine://run-a/weights/0001 for download"));
    assert!(outcome
        .stdout
        .starts_with("Checkpoint download: spine://run-a/weights/0001\n"));
    assert!(outcome.stdout.contains("run-a_weights_0001"));

    let target = sandbox.path("run-a_weights_0001");
    for (name, data) in mock::checkpoint_files() {
        assert_eq!(std::fs::read(target.join(name)).unwrap(), data, "{name}");
    }
    // Two "pending" answers, then the file list.
    assert_eq!(
        sandbox
            .server
            .calls("/v1/training_runs/run-a/checkpoints/weights/0001/files")
            .len(),
        3
    );
    let links: Vec<_> = sandbox
        .server
        .requests()
        .into_iter()
        .filter(|request| request.target.starts_with("/_signed/"))
        .collect();
    assert_eq!(links.len(), 2);
    assert!(links.iter().all(|request| request.api_key.is_none()));
}

#[test]
fn download_reports_json_and_honours_output_and_force() {
    let sandbox = Sandbox::logged_in();
    let path = "spine://run-b/sampler_weights/final";
    let document = sandbox
        .run(&["checkpoint", "download", path, "-o", "models", "-f", "json"])
        .success()
        .json();
    assert_eq!(document["spine_path"], path);
    assert_eq!(document["file_count"], 2);
    assert_eq!(document["file_size_bytes"], 4096 + 15);
    assert!(sandbox
        .path("models/run-b_sampler_weights_final/weights/part-0000.bin")
        .exists());

    // A second download into the same place is refused unless forced.
    let stale = sandbox.path("models/run-b_sampler_weights_final/stale.txt");
    std::fs::write(&stale, "old").unwrap();
    let refused = sandbox
        .run(&["checkpoint", "download", path, "-o", "models"])
        .failure(1);
    assert!(refused
        .stderr
        .starts_with("Error: The target directory already exists: "));
    assert!(stale.exists());
    sandbox
        .run(&["checkpoint", "download", path, "-o", "models", "--force"])
        .success();
    assert!(!stale.exists());
    assert!(sandbox
        .path("models/run-b_sampler_weights_final/config.json")
        .exists());
}

#[test]
fn download_renews_links_that_are_about_to_expire() {
    let sandbox = Sandbox::logged_in();
    sandbox.server.state().links_expire_soon = true;
    sandbox
        .run(&["checkpoint", "download", "spine://run-a/weights/0001"])
        .success();
    // The first list, then a fresh one before each of the two files.
    assert_eq!(
        sandbox
            .server
            .calls("/v1/training_runs/run-a/checkpoints/weights/0001/files")
            .len(),
        3
    );
}

#[test]
fn download_refuses_file_paths_that_leave_the_target_directory() {
    let sandbox = Sandbox::logged_in();
    sandbox.server.state().unsafe_file_path = Some("../escaped.txt".to_string());
    let outcome = sandbox
        .run(&[
            "checkpoint",
            "download",
            "spine://run-a/weights/0001",
            "-o",
            "out",
        ])
        .failure(1);
    assert!(outcome
        .stderr
        .starts_with("Error: Unsafe file path in the checkpoint: ../escaped.txt\n"));
    assert!(!sandbox.path("out/run-a_weights_0001").exists());
    assert!(!sandbox.path("out/escaped.txt").exists());
    assert!(!sandbox.path("escaped.txt").exists());
}

// ------------------------------------------------------------------ sessions

#[test]
fn export_trace_downloads_the_trace() {
    let sandbox = Sandbox::logged_in();
    sandbox.server.state().pending_answers = 3;
    let outcome = sandbox
        .run(&["session", "export-trace", "sess-0001"])
        .success();
    assert!(outcome
        .stderr
        .contains("Building the trace for session sess-0001"));
    assert!(outcome.stdout.starts_with("Trace export: sess-0001\n"));
    assert!(outcome.stdout.contains("sess-0001.trace"));
    assert_eq!(
        std::fs::read(sandbox.path("sess-0001.trace")).unwrap(),
        mock::trace_bytes("sess-0001")
    );
    assert_eq!(
        sandbox
            .server
            .calls("/v1/sessions/sess-0001/trace_export")
            .len(),
        4
    );
    let link = sandbox
        .server
        .requests()
        .into_iter()
        .find(|request| request.target.starts_with("/_signed/trace/"))
        .unwrap();
    assert_eq!(link.api_key, None);
}

#[test]
fn export_trace_to_a_chosen_file_as_json() {
    let sandbox = Sandbox::logged_in();
    let document = sandbox
        .run(&[
            "session",
            "export-trace",
            "sess-0002",
            "-o",
            "traces/two.bin",
            "-f",
            "json",
        ])
        .success()
        .json();
    assert_eq!(
        document,
        json!({
            "session_id": "sess-0002",
            "destination": "traces/two.bin",
            "file_size_bytes": mock::trace_bytes("sess-0002").len()
        })
    );
    assert!(sandbox.path("traces/two.bin").exists());
}

#[test]
fn export_trace_url_only_prints_just_the_link() {
    let sandbox = Sandbox::logged_in();
    let outcome = sandbox
        .run(&["session", "export-trace", "sess-0003", "--url-only"])
        .success();
    assert_eq!(
        outcome.stdout,
        format!(
            "{}/_signed/trace/sess-0003?signature=mock\n",
            sandbox.server.url
        )
    );
    assert!(!sandbox.path("sess-0003.trace").exists());
    let document = sandbox
        .run(&[
            "session",
            "export-trace",
            "sess-0003",
            "--url-only",
            "-f",
            "json",
        ])
        .success()
        .json();
    assert_eq!(document["session_id"], "sess-0003");
    assert!(document["url"]
        .as_str()
        .unwrap()
        .ends_with("/_signed/trace/sess-0003?signature=mock"));
}

#[test]
fn export_trace_failures_are_reported() {
    let sandbox = Sandbox::logged_in();
    let failed = sandbox
        .run(&["session", "export-trace", "broken"])
        .failure(1);
    assert_eq!(
        failed.stderr,
        "Error: The trace export failed for session broken\nThe session has no recorded requests\n"
    );
    let missing = sandbox
        .run(&["session", "export-trace", "missing"])
        .failure(1);
    assert!(missing
        .stderr
        .contains("Session not found (HTTP 404 from GET /v1/sessions/missing/trace_export)"));
    assert!(!sandbox.path("broken.trace").exists());
    assert!(!sandbox.path("missing.trace").exists());
}

#[test]
fn ids_are_percent_encoded_in_request_paths() {
    let sandbox = Sandbox::logged_in();
    sandbox
        .run(&["session", "export-trace", "a b/c", "--url-only"])
        .success();
    assert_eq!(
        sandbox.server.calls("/v1/sessions"),
        ["GET /v1/sessions/a%20b%2Fc/trace_export"]
    );
}

// --------------------------------------------------------------------- other

#[test]
fn version_in_both_forms() {
    let sandbox = Sandbox::new();
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(
        sandbox.run(&["--version"]).success().stdout,
        format!("spine {version}\n")
    );
    assert_eq!(
        sandbox.run(&["version"]).success().stdout,
        format!("spine {version}\n")
    );
    assert_eq!(
        sandbox.run(&["version", "-f", "json"]).success().json(),
        json!({"version": version})
    );
}

#[test]
fn the_key_is_never_sent_over_plain_http_to_another_machine() {
    let sandbox = Sandbox::new()
        .env("SPINE_API_KEY", VALID_KEY)
        .env("SPINE_BASE_URL", "http://api.example.com");
    let outcome = sandbox.run(&["auth", "whoami"]).failure(1);
    assert!(outcome
        .stderr
        .starts_with("Error: Refusing to send the API key over an unencrypted connection\n"));
}

#[test]
fn usage_errors_exit_with_2() {
    let sandbox = Sandbox::new();
    sandbox.run(&["auth", "nonsense"]).failure(2);
    sandbox
        .run(&["--format", "xml", "auth", "status"])
        .failure(2);
    sandbox.run(&["billing", "usage", "2026-12-01"]).failure(2);
}

// ---------------------------------------------------------------------- task

fn write(sandbox: &Sandbox, relative: &str, text: &str) -> String {
    let path = sandbox.path(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path.to_str().unwrap().to_string()
}

#[test]
fn task_create_uploads_the_files_straight_to_storage_without_the_key() {
    let sandbox = Sandbox::logged_in();
    let orders = write(&sandbox, "in/orders.csv", "id,zone\n1,4\n2,7\n");
    let rules = write(
        &sandbox,
        "in/how we work.md",
        "# Rules\nNearest vehicle first.\n",
    );
    let outcome = sandbox
        .run(&[
            "task",
            "create",
            "--goal",
            "Assign orders with less delay.",
            "--name",
            "Dispatch",
            "--current-method",
            "Nearest vehicle.",
            "--data",
            &orders,
            "--knowledge",
            &rules,
        ])
        .success();
    assert_eq!(
        outcome.stdout,
        "Created task task-1 (Dispatch).\nThe task has 2 file(s). It is in the web console too.\n"
    );
    assert!(
        outcome
            .stderr
            .contains("Uploading orders.csv (16 B) to data/"),
        "{}",
        outcome.stderr
    );

    let state = sandbox.server.state();
    let task = &state.tasks[0];
    assert_eq!(task["goal"], "Assign orders with less delay.");
    assert_eq!(task["current_method"], "Nearest vehicle.");
    let files = task["files"].as_array().unwrap();
    assert_eq!(files[0]["name"], "orders.csv");
    assert_eq!(
        (&files[0]["kind"], &files[0]["content_type"]),
        (&json!("data"), &json!("text/csv"))
    );
    assert_eq!(
        (&files[1]["name"], &files[1]["kind"]),
        (&json!("how we work.md"), &json!("knowledge"))
    );
    assert!(files.iter().all(|file| file["status"] == "ready"));
    assert_eq!(
        state.task_objects[files[0]["id"].as_str().unwrap()],
        b"id,zone\n1,4\n2,7\n"
    );
    // The API gets the key; the signed upload links never do.
    for request in &state.requests {
        let signed = request.target.starts_with("/_signed/");
        assert_eq!(request.api_key.is_none(), signed, "{}", request.target);
    }
    assert_eq!(
        state.requests.iter().filter(|r| r.method == "PUT").count(),
        2
    );
}

#[test]
fn task_create_needs_a_goal_and_readable_files_before_anything_is_made() {
    let sandbox = Sandbox::logged_in();
    let outcome = sandbox.run(&["task", "create", "--name", "x"]).failure(1);
    assert!(
        outcome.stderr.starts_with("Error: A task needs a goal"),
        "{}",
        outcome.stderr
    );
    let empty = write(&sandbox, "in/empty.csv", "");
    for bad in [
        empty.as_str(),
        sandbox.path("in/missing.csv").to_str().unwrap(),
        sandbox.path("in").to_str().unwrap(),
    ] {
        let outcome = sandbox
            .run(&["task", "create", "--goal", "g", "--data", bad])
            .failure(1);
        assert!(
            outcome.stderr.starts_with("Error: Cannot upload this file"),
            "{}",
            outcome.stderr
        );
    }
    assert!(sandbox.server.state().tasks.is_empty());
    assert!(sandbox.server.calls("/v1/tasks").is_empty());
}

#[test]
fn task_list_info_and_update_show_what_the_console_made() {
    let sandbox = Sandbox::logged_in();
    sandbox.server.state().tasks.push(json!({
        "id": "task-web", "name": "Restock", "goal": "Order the right number of cases.",
        "success": null, "current_method": "Order 3 below 30.", "constraints": null,
        "instructions": "Weekends sell more.", "created_via": "console", "created_by": "ada@example.com",
        "created_at": "2026-12-10T09:00:00Z", "updated_at": "2026-12-10T09:30:00Z",
        "files": [{"id": "f1", "kind": "data", "name": "sales.csv", "size_bytes": 2048,
                   "content_type": "text/csv", "status": "ready", "created_via": "console",
                   "created_at": "2026-12-10T09:01:00Z", "uploaded_at": "2026-12-10T09:01:05Z"}],
    }));
    let listed = sandbox.run(&["task", "list"]).success().stdout;
    assert!(listed.contains("1 task(s)"), "{listed}");
    for cell in ["task-web", "Restock", "Console", "2.0 KiB"] {
        assert!(listed.contains(cell), "{cell} in {listed}");
    }
    let info = sandbox.run(&["task", "info", "task-web"]).success().stdout;
    for cell in [
        "Order the right number of cases.",
        "Weekends sell more.",
        "from the console by ada@example.com",
        "sales.csv",
        "ready",
    ] {
        assert!(info.contains(cell), "{cell} in {info}");
    }
    assert!(!info.contains("Success"));

    let updated = sandbox
        .run(&[
            "-f",
            "json",
            "task",
            "update",
            "task-web",
            "--success",
            "Lower cost.",
            "--instructions",
            "",
        ])
        .success()
        .json();
    assert_eq!(updated["success"], "Lower cost.");
    assert_eq!(updated["instructions"], Value::Null);
    assert_eq!(updated["goal"], "Order the right number of cases.");
    let nothing = sandbox.run(&["task", "update", "task-web"]).failure(1);
    assert!(nothing.stderr.starts_with("Error: Nothing to change"));
    let missing = sandbox
        .run(&["task", "info", "task-of-another-org"])
        .failure(1);
    assert!(
        missing.stderr.contains("Task not found. (HTTP 404"),
        "{}",
        missing.stderr
    );
    assert!(sandbox
        .run(&["task", "list"])
        .success()
        .stdout
        .contains("task-web"));
}

#[test]
fn task_download_writes_a_folder_the_agent_can_work_in() {
    let sandbox = Sandbox::logged_in();
    let orders = write(&sandbox, "in/orders.csv", "id,zone\n1,4\n");
    let notes = write(&sandbox, "in/notes.md", "Fuel does not count.\n");
    sandbox
        .run(&[
            "task",
            "create",
            "--goal",
            "Assign orders.",
            "--name",
            "Dispatch v2",
            "--instructions",
            "Be quick.",
            "--data",
            &orders,
            "--knowledge",
            &notes,
        ])
        .success();
    let target = sandbox.path("work");
    let outcome = sandbox
        .run(&["task", "download", "task-1", "-o", target.to_str().unwrap()])
        .success();
    assert_eq!(
        outcome.stdout,
        format!("Wrote task.json and 2 file(s) to {}\n", target.display())
    );
    assert_eq!(read(&target.join("data/orders.csv")), "id,zone\n1,4\n");
    assert_eq!(
        read(&target.join("knowledge/notes.md")),
        "Fuel does not count.\n"
    );
    let task: Value = serde_json::from_str(&read(&target.join("task.json"))).unwrap();
    assert_eq!(task["goal"], "Assign orders.");
    assert_eq!(task["instructions"], "Be quick.");
    assert_eq!(task["data"], json!(["data/orders.csv"]));
    assert_eq!(task["knowledge"], json!(["knowledge/notes.md"]));
    assert_eq!(task["source"]["task_id"], "task-1");
    assert!(task.get("success").is_none());

    // A folder that has something in it is left alone unless --force is given.
    let again = sandbox
        .run(&["task", "download", "task-1", "-o", target.to_str().unwrap()])
        .failure(1);
    assert!(again.stderr.contains("is not empty"), "{}", again.stderr);
    sandbox
        .run(&[
            "task",
            "download",
            "task-1",
            "-o",
            target.to_str().unwrap(),
            "--force",
        ])
        .success();
}

#[test]
fn task_download_refuses_a_file_name_that_leaves_the_folder() {
    let sandbox = Sandbox::logged_in();
    let orders = write(&sandbox, "in/orders.csv", "x\n");
    sandbox.server.state().unsafe_task_file_name = Some("../../escaped.csv".into());
    sandbox
        .run(&["task", "create", "--goal", "g", "--data", &orders])
        .success();
    let target = sandbox.path("work");
    let outcome = sandbox
        .run(&["task", "download", "task-1", "-o", target.to_str().unwrap()])
        .failure(1);
    assert!(
        outcome
            .stderr
            .starts_with("Error: Refusing to write a file outside the task folder"),
        "{}",
        outcome.stderr
    );
    assert!(!sandbox.path("escaped.csv").exists());
}

#[test]
fn a_failed_upload_releases_its_reservation_and_says_what_to_do() {
    let sandbox = Sandbox::logged_in();
    let orders = write(&sandbox, "in/orders.csv", "x\n");
    sandbox.server.state().uploads_fail = true;
    let outcome = sandbox
        .run(&["task", "create", "--goal", "g", "--data", &orders])
        .failure(1);
    assert!(
        outcome
            .stderr
            .contains("Error: Could not upload orders.csv\nthe link answered with HTTP 403"),
        "{}",
        outcome.stderr
    );
    assert!(outcome
        .stderr
        .contains("add the remaining files with 'spine task upload task-1 <FILE>'"));
    assert_eq!(sandbox.server.state().tasks[0]["files"], json!([]));

    sandbox.server.state().uploads_fail = false;
    let outcome = sandbox
        .run(&["task", "upload", "task-1", &orders])
        .success();
    assert_eq!(outcome.stdout, "Uploaded 1 file(s) to task task-1.\n");
    // The same name twice is the server's to refuse.
    let twice = sandbox
        .run(&["task", "upload", "task-1", &orders])
        .failure(1);
    assert!(
        twice.stderr.contains("already has a file with that name"),
        "{}",
        twice.stderr
    );
}

#[test]
fn task_remove_file_and_delete_ask_before_deleting() {
    let sandbox = Sandbox::logged_in();
    let orders = write(&sandbox, "in/orders.csv", "x\n");
    sandbox
        .run(&[
            "task", "create", "--goal", "g", "--name", "T", "--data", &orders,
        ])
        .success();
    let wrong = sandbox
        .run(&[
            "task",
            "remove-file",
            "task-1",
            "orders.csv",
            "--kind",
            "knowledge",
        ])
        .failure(1);
    assert!(wrong
        .stderr
        .starts_with("Error: The task has no file knowledge/orders.csv"));
    let removed = sandbox
        .run(&["task", "remove-file", "task-1", "orders.csv"])
        .success();
    assert_eq!(
        removed.stdout,
        "Removed data/orders.csv from task task-1.\n"
    );
    assert!(sandbox.server.state().task_objects.is_empty());

    let kept = sandbox
        .run_with_input(&["task", "delete", "task-1"], "n\n")
        .success();
    assert!(
        kept.stderr
            .contains("Will delete task 'T' and its 0 file(s)"),
        "{}",
        kept.stderr
    );
    assert!(kept.stderr.contains("Nothing was deleted."));
    assert_eq!(sandbox.server.state().tasks.len(), 1);
    let deleted = sandbox
        .run(&["task", "delete", "task-1", "--yes"])
        .success();
    assert_eq!(deleted.stdout, "Deleted task task-1.\n");
    assert!(sandbox.server.state().tasks.is_empty());
}

#[test]
fn task_commands_need_a_credential() {
    let sandbox = Sandbox::new();
    let outcome = sandbox.run(&["task", "list"]).failure(1);
    assert!(
        outcome.stderr.contains("spine auth login"),
        "{}",
        outcome.stderr
    );
    assert!(sandbox.server.requests().is_empty());
}

// ---------------------------------------------------------------------- runs

fn a_task(sandbox: &Sandbox) {
    sandbox.server.state().tasks.push(json!({
        "id": "task-web", "name": "Order dispatch", "goal": "Assign orders to vehicles.",
        "created_via": "console", "created_by": "ada@example.com", "files": [],
    }));
}

fn steps(sandbox: &Sandbox, steps: &[(&str, u64, &str)]) {
    sandbox.server.state().run_steps = steps
        .iter()
        .map(|(stage, progress, message)| (stage.to_string(), *progress, message.to_string()))
        .collect();
}

#[test]
fn run_start_watch_follows_a_run_to_its_result() {
    let sandbox = Sandbox::logged_in();
    a_task(&sandbox);
    steps(
        &sandbox,
        &[
            ("planning", 8, "Planning the training."),
            (
                "building",
                18,
                "Preparing the task environment from the data.",
            ),
            (
                "training",
                68,
                "Training: 50% of the planned practice is done.",
            ),
            (
                "evaluating",
                92,
                "Evaluating on scenarios the model never trained on.",
            ),
        ],
    );
    let outcome = sandbox
        .run(&[
            "run",
            "start",
            "task-web",
            "--max-gpu-hours",
            "0.5",
            "--profile",
            "thorough",
            "--watch",
            "--interval",
            "1",
        ])
        .success();
    let sent = sandbox.server.requests();
    let started = sent
        .iter()
        .find(|r| r.method == "POST" && r.target == "/v1/runs")
        .unwrap();
    let body: Value = serde_json::from_str(&started.body).unwrap();
    assert_eq!(
        body,
        json!({"task_id": "task-web", "max_gpu_hours": "0.5", "profile": "thorough"})
    );
    // Each change is one line when the output is not a terminal, with the bar in front.
    let lines: Vec<&str> = outcome
        .stderr
        .lines()
        .filter(|l| l.starts_with('['))
        .collect();
    assert_eq!(lines.len(), 5, "{}", outcome.stderr);
    assert!(
        lines[0].contains("  8%  Planning: Planning the training."),
        "{}",
        lines[0]
    );
    assert!(
        lines[2].starts_with("[################--------]  68%  Training:"),
        "{}",
        lines[2]
    );
    assert!(
        lines[4].starts_with("[########################] 100%  Finished:"),
        "{}",
        lines[4]
    );
    for cell in [
        "Run run-1",
        "Order dispatch",
        "Finished",
        "Better than the current method",
        "-4.25",
        "1.75 ± 0.3",
        "0.5 GPU-hours",
        "from the CLI by ada@example.com",
    ] {
        assert!(
            outcome.stdout.contains(cell),
            "{cell} in {}",
            outcome.stdout
        );
    }
}

#[test]
fn run_watch_ends_with_an_error_when_the_run_fails_and_shows_its_questions() {
    let sandbox = Sandbox::logged_in();
    a_task(&sandbox);
    steps(&sandbox, &[("planning", 8, "Planning the training.")]);
    sandbox.server.state().run_ends = (
        "failed".to_string(),
        "The task needs more detail before it can be trained.".to_string(),
        json!({"reason": "needs_detail", "questions": ["What counts as a late delivery?"]}),
    );
    sandbox
        .run(&["run", "start", "task-web", "--max-gpu-hours", "1"])
        .success();
    let outcome = sandbox
        .run(&["run", "watch", "run-1", "--interval", "1"])
        .failure(1);
    assert!(outcome.stdout.contains("Failed"), "{}", outcome.stdout);
    assert!(
        outcome.stdout.contains("- What counts as a late delivery?"),
        "{}",
        outcome.stdout
    );
    // The bar stays where the run stopped.
    assert!(outcome.stdout.contains("]   8%"), "{}", outcome.stdout);
    assert!(
        outcome.stderr.contains("The run failed"),
        "{}",
        outcome.stderr
    );
    assert!(
        outcome.stderr.contains("needs more detail"),
        "{}",
        outcome.stderr
    );
}

#[test]
fn run_list_info_and_cancel_show_what_the_console_started() {
    let sandbox = Sandbox::logged_in();
    let empty = sandbox.run(&["run", "list"]).success().stdout;
    assert!(empty.contains("No runs yet. Start one with"), "{empty}");
    sandbox.server.state().runs.push(json!({
        "id": "run-web", "task_id": "task-web", "task_name": "Order dispatch", "status": "running",
        "stage": "training", "progress": 60, "message": "Training.", "max_gpu_hours": 2.0,
        "cancel_requested": false, "result": null, "stages": [], "created_via": "console",
        "created_by": "ada@example.com", "created_at": "2026-12-11T09:00:00Z",
        "started_at": "2026-12-11T09:00:10Z", "finished_at": null, "updated_at": "2026-12-11T09:10:00Z",
    }));
    let listed = sandbox
        .run(&["run", "list", "--task", "task-web"])
        .success()
        .stdout;
    for cell in [
        "1 run(s)",
        "run-web",
        "Order dispatch",
        "Training",
        " 60%",
        "Console",
    ] {
        assert!(listed.contains(cell), "{cell} in {listed}");
    }
    assert!(sandbox
        .server
        .requests()
        .iter()
        .any(|r| r.target == "/v1/runs?task_id=task-web"));
    let other = sandbox
        .run(&["run", "list", "--task", "task-other"])
        .success()
        .stdout;
    assert!(other.contains("No runs yet"), "{other}");
    let info = sandbox.run(&["run", "info", "run-web"]).success().stdout;
    for cell in [
        "Run run-web",
        "Running",
        "Training",
        "2 GPU-hours",
        "from the console by ada@example.com",
    ] {
        assert!(info.contains(cell), "{cell} in {info}");
    }
    let json_out = sandbox
        .run(&["run", "info", "run-web", "-f", "json"])
        .success()
        .stdout;
    let parsed: Value = serde_json::from_str(&json_out).unwrap();
    assert_eq!(parsed["progress"], 60);

    let kept = sandbox
        .run_with_input(&["run", "cancel", "run-web"], "n\n")
        .success();
    assert!(
        kept.stderr.contains("Nothing was cancelled"),
        "{}",
        kept.stderr
    );
    assert!(!sandbox
        .server
        .requests()
        .iter()
        .any(|r| r.target.ends_with("/cancel")));
    let asked = sandbox
        .run(&["run", "cancel", "run-web", "-y"])
        .success()
        .stdout;
    assert!(asked.contains("was asked to stop"), "{asked}");
    assert!(sandbox
        .run(&["run", "info", "missing"])
        .failure(1)
        .stderr
        .contains("Run not found"));
}

#[test]
fn run_info_shows_live_metrics_summary_and_strips_internal_metric_fields() {
    let sandbox = Sandbox::logged_in();
    let metrics = json!({
        "iteration": 48,
        "total_iterations": 64,
        "round": 6,
        "total_rounds": 8,
        "episodes": 76800,
        "episodes_per_sec": 245.8,
        "eta_seconds": 104.0,
        "gpu_hours_used": 1.38,
        "algorithm": "hidden",
        "best": {"round": 6, "step": 48, "score": -818.4, "difference": 93.6, "optimizer": "hidden"},
        "checkpoints": [
            {"name": "round-6", "round": 6, "step": 48, "score": -818.4, "difference": 93.6, "best": true},
            {"name": "../lanes.so", "round": 1, "step": 8, "score": -900.0}
        ],
        "events": [
            {"elapsed_seconds": 312.4, "kind": "eval", "message": "Eval round 6: score -818.4 (+93.6 vs baseline)"},
            {"elapsed_seconds": 313.0, "kind": "eval", "message": "Loaded /tmp/lanes.so on cuda"}
        ]
    });
    sandbox.server.state().runs.push(json!({
        "id": "run-metrics",
        "task_id": "task-web",
        "task_name": "Delivery routing",
        "status": "running",
        "stage": "training",
        "progress": 75,
        "message": "Training: 75% of the planned practice is done.",
        "max_gpu_hours": 4.0,
        "profile": "balanced",
        "cancel_requested": false,
        "result": null,
        "stages": [],
        "metrics": metrics,
        "created_via": "api_key",
        "created_by": "ada@example.com",
        "created_at": "2026-12-16T08:02:00Z",
        "started_at": "2026-12-16T08:02:00Z",
        "finished_at": null,
        "updated_at": "2026-12-16T08:07:12Z"
    }));

    let table = sandbox
        .run(&["run", "info", "run-metrics"])
        .success()
        .stdout;
    for want in [
        "48 / 64 (round 6/8)",
        "76800",
        "-818.4 (+93.6 vs baseline)",
        "245.8 episodes/s",
        "1.38",
    ] {
        assert!(table.contains(want), "missing {want:?} in:\n{table}");
    }
    assert!(!table.contains("hidden") && !table.contains("lanes.so"));

    let json_out = sandbox
        .run(&["run", "info", "run-metrics", "-f", "json"])
        .success()
        .json();
    let serialized = json_out.to_string();
    assert!(
        !serialized.contains("hidden")
            && !serialized.contains("lanes.so")
            && !serialized.contains("cuda")
    );
    assert_eq!(json_out["metrics"]["iteration"], 48);
    assert_eq!(json_out["metrics"]["best"]["score"], -818.4);
    assert_eq!(json_out["metrics"]["events"].as_array().unwrap().len(), 1);
    assert!(json_out["metrics"]["checkpoints"][1].get("name").is_none());
}

#[test]
fn run_start_leaves_balanced_to_the_platform() {
    // "balanced" is the platform's default: the request omits it, so an older
    // platform that knows no profile accepts it.
    let sandbox = Sandbox::logged_in();
    a_task(&sandbox);
    sandbox
        .run(&[
            "run",
            "start",
            "task-web",
            "--max-gpu-hours",
            "0.5",
            "--profile",
            "balanced",
        ])
        .success();
    let sent = sandbox.server.requests();
    let started = sent
        .iter()
        .find(|r| r.method == "POST" && r.target == "/v1/runs")
        .unwrap();
    let body: Value = serde_json::from_str(&started.body).unwrap();
    assert_eq!(body, json!({"task_id": "task-web", "max_gpu_hours": "0.5"}));
}

#[test]
fn run_start_sends_the_chosen_profile_and_the_run_shows_it() {
    let sandbox = Sandbox::logged_in();
    a_task(&sandbox);
    sandbox
        .run(&[
            "run",
            "start",
            "task-web",
            "--max-gpu-hours",
            "0.5",
            "--profile",
            "fast",
        ])
        .success();
    let sent = sandbox.server.requests();
    let started = sent
        .iter()
        .find(|r| r.method == "POST" && r.target == "/v1/runs")
        .unwrap();
    let body: Value = serde_json::from_str(&started.body).unwrap();
    assert_eq!(
        body,
        json!({"task_id": "task-web", "max_gpu_hours": "0.5", "profile": "fast"})
    );
    let shown = sandbox.run(&["run", "info", "run-1"]).success().stdout;
    assert!(
        shown.contains("Profile") && shown.contains("fast"),
        "{shown}"
    );
    // A profile outside the three is refused before anything is sent.
    sandbox
        .run(&[
            "run",
            "start",
            "task-web",
            "--max-gpu-hours",
            "0.5",
            "--profile",
            "extreme",
        ])
        .failure(2);
}

#[test]
fn model_serve_sends_the_chosen_latency_tier_and_no_body_for_standard() {
    let sandbox = Sandbox::logged_in();
    sandbox.server.state().serving_open = true;
    sandbox
        .server
        .state()
        .models
        .push(a_model("model-web", "better", "off"));
    sandbox
        .run(&[
            "model",
            "serve",
            "model-web",
            "--latency-tier",
            "low-latency",
        ])
        .success();
    let sent = sandbox.server.requests();
    let served = sent
        .iter()
        .rev()
        .find(|r| r.method == "POST" && r.target == "/v1/models/model-web/serve")
        .unwrap();
    let body: Value = serde_json::from_str(&served.body).unwrap();
    assert_eq!(body, json!({"latency_tier": "low-latency"}));
    // An unknown latency tier is refused before anything is sent.
    sandbox
        .run(&["model", "serve", "model-web", "--latency-tier", "turbo"])
        .failure(2);
    for args in [
        vec!["model", "serve", "model-web"],
        vec!["model", "serve", "model-web", "--latency-tier", "standard"],
    ] {
        sandbox.run(&args).success();
        let plain = sandbox.server.requests();
        let last = plain
            .iter()
            .rev()
            .find(|r| r.method == "POST" && r.target == "/v1/models/model-web/serve")
            .unwrap();
        assert!(last.body.is_empty(), "{}", last.body);
    }
}

#[test]
fn a_model_trained_on_the_host_shows_cpu_hours_and_no_gpu_hours() {
    let sandbox = Sandbox::logged_in();
    let mut model = a_model("model-cpu", "better", "off");
    model["training"] = json!({"seconds": 39.0, "practice_episodes": 38400, "steps": 150,
                               "gpu_hours": 0.0, "cpu_hours": 0.0109});
    sandbox.server.state().models.push(model);
    let shown = sandbox
        .run(&["model", "info", "model-cpu"])
        .success()
        .stdout;
    assert!(
        shown.contains("CPU-hours used") && shown.contains("0.0109"),
        "{shown}"
    );
    assert!(!shown.contains("GPU-hours used"), "{shown}");
}

#[test]
fn run_start_says_when_training_is_not_open_and_checks_the_budget_first() {
    let sandbox = Sandbox::logged_in();
    a_task(&sandbox);
    for bad in ["0", "0.00001", "lots", "1e3"] {
        let refused = sandbox
            .run(&["run", "start", "task-web", "--max-gpu-hours", bad])
            .failure(1);
        assert!(
            refused.stderr.contains("not a usable budget"),
            "{}",
            refused.stderr
        );
    }
    assert!(!sandbox
        .server
        .requests()
        .iter()
        .any(|r| r.target == "/v1/runs"));
    sandbox.server.state().training_open = false;
    let closed = sandbox
        .run(&["run", "start", "task-web", "--max-gpu-hours", "1"])
        .failure(1);
    assert!(
        closed.stderr.contains("Training is not open yet."),
        "{}",
        closed.stderr
    );
    let listed = sandbox.run(&["run", "list"]).success().stdout;
    assert!(listed.contains("Training is not open yet."), "{listed}");
    sandbox.server.state().training_open = true;
    let missing = sandbox
        .run(&["run", "start", "task-none", "--max-gpu-hours", "1"])
        .failure(1);
    assert!(
        missing.stderr.contains("Task not found"),
        "{}",
        missing.stderr
    );
}

fn a_model(id: &str, verdict: &str, serving: &str) -> Value {
    json!({
        "id": id, "name": "Stock orders", "task_name": "Stock orders", "run_id": "run-web",
        "size_bytes": 482_133, "created_by": "ada@example.com", "created_at": "2026-12-11T09:30:00Z",
        "training": {"seconds": 3725.0, "practice_episodes": 64000, "steps": 1200, "gpu_hours": 1.0347},
        "evaluation": {
            "verdict": verdict, "policy_score": -4.285, "baseline_score": -5.995, "difference": 1.71,
            "margin": 0.27, "scenarios": 64,
        },
        "input_schema": {"type": "object", "fields": {"stock": "integer", "day": "integer"}},
        "output_schema": {"type": "object", "fields": {"order_cases": "integer"}},
        "serving": {"status": serving, "since": null, "decisions": 12, "last_decision_at": null},
    })
}

#[test]
fn model_list_and_info_show_how_a_model_was_trained_and_nothing_of_how_it_works() {
    let sandbox = Sandbox::logged_in();
    let empty = sandbox.run(&["model", "list"]).success().stdout;
    assert!(
        empty.contains("No models yet. A run that finishes leaves one."),
        "{empty}"
    );
    sandbox
        .server
        .state()
        .models
        .push(a_model("model-web", "better", "off"));
    let listed = sandbox.run(&["model", "list"]).success().stdout;
    for cell in [
        "1 model(s)",
        "model-web",
        "Stock orders",
        "Better",
        "1 h 2 min 5 s",
        "Not served",
    ] {
        assert!(listed.contains(cell), "{cell} in {listed}");
    }
    let info = sandbox
        .run(&["model", "info", "model-web"])
        .success()
        .stdout;
    for line in [
        "Model model-web",
        "run-web",
        "470.8 KiB",
        "1 h 2 min 5 s",
        "1.0347",
        "64000",
        "1200",
        "Better than the current method",
        "1.71 ± 0.27",
        "Held-out scenarios",
        "Not served",
        "A state has this form:",
        "\"stock\": \"integer\"",
        "A decision has this form:",
    ] {
        assert!(info.contains(line), "{line} in {info}");
    }
    let json = sandbox
        .run(&["model", "info", "model-web", "-f", "json"])
        .success()
        .stdout;
    let parsed: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed["evaluation"]["verdict"], "better");
    let renamed = sandbox
        .run(&["model", "rename", "model-web", "Dispatch v2"])
        .success()
        .stdout;
    assert!(renamed.contains("is now named 'Dispatch v2'"), "{renamed}");
    let missing = sandbox.run(&["model", "info", "model-other"]).failure(1);
    assert!(
        missing.stderr.contains("Model not found."),
        "{}",
        missing.stderr
    );
}

#[test]
fn model_serve_decide_stop_and_delete() {
    let sandbox = Sandbox::logged_in();
    sandbox
        .server
        .state()
        .models
        .push(a_model("model-web", "better", "off"));
    sandbox
        .server
        .state()
        .models
        .push(a_model("model-weak", "not_better", "off"));
    let closed = sandbox.run(&["model", "serve", "model-web"]).failure(1);
    assert!(
        closed.stderr.contains("Serving is not open yet."),
        "{}",
        closed.stderr
    );
    // The server said why: the credential is not blamed for it.
    assert!(
        closed.stderr.contains("The request was refused") && !closed.stderr.contains("credential"),
        "{}",
        closed.stderr
    );
    let unserved = sandbox
        .run(&["model", "decide", "model-web", "--state", "{\"stock\": 4}"])
        .failure(1);
    assert!(
        unserved.stderr.contains("Start serving it first"),
        "{}",
        unserved.stderr
    );
    sandbox.server.state().serving_open = true;
    let weak = sandbox.run(&["model", "serve", "model-weak"]).failure(1);
    assert!(
        weak.stderr.contains("did not beat the current method"),
        "{}",
        weak.stderr
    );
    let starting = sandbox
        .run(&["model", "serve", "model-web"])
        .success()
        .stdout;
    assert!(
        starting.contains("Model model-web is starting."),
        "{starting}"
    );
    sandbox.server.state().models[0]["serving"]["status"] = json!("on");

    // A state that is not JSON never leaves this machine.
    let before = sandbox.server.requests().len();
    let bad = sandbox
        .run(&["model", "decide", "model-web", "--state", "stock=4"])
        .failure(1);
    assert!(bad.stderr.contains("--state is not JSON"), "{}", bad.stderr);
    assert_eq!(sandbox.server.requests().len(), before);

    let decided = sandbox
        .run(&[
            "model",
            "decide",
            "model-web",
            "--state",
            "{\"stock\": 4, \"day\": 2}",
            "--taken",
            "{\"order_cases\": 0}",
        ])
        .success()
        .stdout;
    for line in [
        "{\"order_cases\":3}",
        "82%",
        "-1.4",
        "Same as what was done",
        "No",
        "What it weighed",
        "11%",
    ] {
        assert!(decided.contains(line), "{line} in {decided}");
    }
    let sent = sandbox.server.requests();
    let request = sent
        .iter()
        .rev()
        .find(|r| r.target == "/v1/models/model-web/decide")
        .unwrap();
    let body: Value = serde_json::from_str(&request.body).unwrap();
    assert_eq!(
        body,
        json!({"state": {"stock": 4, "day": 2}, "taken": {"order_cases": 0}})
    );
    // The latency line and the id to report the outcome against.
    for line in ["12.4 ms", support::mock::DECISION_ID] {
        assert!(decided.contains(line), "{line} in {decided}");
    }
    assert!(!decided.contains("simulations"), "{decided}");
    // Fast effort asks for the quickest answer; standard omits the field.
    let quick = sandbox
        .run(&[
            "model",
            "decide",
            "model-web",
            "--state",
            "{\"stock\": 4}",
            "--effort",
            "fast",
        ])
        .success()
        .stdout;
    assert!(quick.contains("0.4 ms"), "{quick}");
    let sent = sandbox.server.requests();
    let request = sent
        .iter()
        .rev()
        .find(|r| r.target == "/v1/models/model-web/decide")
        .unwrap();
    let body: Value = serde_json::from_str(&request.body).unwrap();
    assert_eq!(body, json!({"state": {"stock": 4}, "effort": "fast"}));
    sandbox
        .run(&[
            "model",
            "decide",
            "model-web",
            "--state",
            "{\"stock\": 4}",
            "--effort",
            "standard",
        ])
        .success();
    let sent = sandbox.server.requests();
    let request = sent
        .iter()
        .rev()
        .find(|r| r.target == "/v1/models/model-web/decide")
        .unwrap();
    let body: Value = serde_json::from_str(&request.body).unwrap();
    assert_eq!(body, json!({"state": {"stock": 4}}));
    let invalid = sandbox
        .run(&[
            "model",
            "decide",
            "model-web",
            "--state",
            "{}",
            "--effort",
            "max",
        ])
        .failure(2);
    assert!(invalid.stderr.contains("max"), "{}", invalid.stderr);

    // The outcome of that decision: a reward, what happened, or both.
    let reported = sandbox
        .run(&[
            "model",
            "outcome",
            support::mock::DECISION_ID,
            "--reward",
            "-2",
            "--outcome",
            "{\"late_deliveries\": 2}",
        ])
        .success()
        .stdout;
    assert!(reported.contains("Recorded the outcome"), "{reported}");
    let sent = sandbox.server.requests();
    let request = sent
        .iter()
        .rev()
        .find(|r| r.target == "/v1/outcomes")
        .unwrap();
    let body: Value = serde_json::from_str(&request.body).unwrap();
    assert_eq!(
        body,
        json!({"decision_id": support::mock::DECISION_ID, "reward": -2.0,
               "outcome": {"late_deliveries": 2}})
    );
    let before = sandbox.server.requests().len();
    let empty = sandbox
        .run(&["model", "outcome", support::mock::DECISION_ID])
        .failure(1);
    assert!(empty.stderr.contains("--reward"), "{}", empty.stderr);
    assert_eq!(sandbox.server.requests().len(), before);
    let unknown = sandbox
        .run(&["model", "outcome", "missing", "--reward", "1"])
        .failure(1);
    assert!(
        unknown.stderr.contains("Decision not found"),
        "{}",
        unknown.stderr
    );
    let state_file = sandbox.path("state.json");
    std::fs::write(&state_file, "{\"stock\": 99}").unwrap();
    let refused = sandbox
        .run(&[
            "model",
            "decide",
            "model-web",
            "--state",
            &format!("@{}", state_file.display()),
        ])
        .failure(1);
    assert!(
        refused.stderr.contains("stock must be between 0 and 40"),
        "{}",
        refused.stderr
    );
    let as_json = sandbox
        .run(&[
            "model",
            "decide",
            "model-web",
            "--state",
            "{\"stock\": 1}",
            "-f",
            "json",
        ])
        .success()
        .stdout;
    let parsed: Value = serde_json::from_str(&as_json).unwrap();
    assert_eq!(parsed["action"], json!({"order_cases": 3}));

    let serving = sandbox
        .run(&["model", "delete", "model-web", "--yes"])
        .failure(1);
    assert!(
        serving.stderr.contains("Stop serving the model"),
        "{}",
        serving.stderr
    );
    let stopped = sandbox
        .run(&["model", "stop", "model-web"])
        .success()
        .stdout;
    assert!(stopped.contains("is no longer served"), "{stopped}");
    let deleted = sandbox
        .run(&["model", "delete", "model-web", "--yes"])
        .success()
        .stdout;
    assert!(deleted.contains("Deleted model model-web."), "{deleted}");
    assert_eq!(sandbox.server.state().models.len(), 1);
}

#[test]
fn model_serving_is_listed_turned_on_and_off_and_explained() {
    let sandbox = Sandbox::logged_in();
    sandbox.server.state().serving_open = true;
    sandbox
        .server
        .state()
        .models
        .push(a_model("model-web", "better", "off"));
    sandbox
        .server
        .state()
        .models
        .push(a_model("model-two", "better", "off"));
    let none = sandbox.run(&["model", "list", "--served"]).success().stdout;
    assert!(none.contains("No model is served now."), "{none}");

    // 'enable' and 'disable' are other names for 'serve' and 'stop'.
    let on = sandbox
        .run(&["model", "enable", "model-web"])
        .success()
        .stdout;
    assert!(on.contains("Model model-web is starting."), "{on}");
    sandbox.server.state().models[0]["serving"]["status"] = json!("on");
    let served = sandbox.run(&["model", "list", "--served"]).success().stdout;
    assert!(
        served.contains("1 model(s) served") && served.contains("model-web"),
        "{served}"
    );
    assert!(!served.contains("model-two"), "{served}");
    let as_json = sandbox
        .run(&["model", "list", "--served", "-f", "json"])
        .success()
        .stdout;
    let parsed: Value = serde_json::from_str(&as_json).unwrap();
    assert_eq!(parsed["models"].as_array().unwrap().len(), 1);

    // How to call it: the two requests, with this model's id and this API's address.
    let how = sandbox.run(&["model", "use", "model-web"]).success().stdout;
    for line in [
        "spine model decide model-web --state @state.json",
        "/v1/models/model-web/decide",
        "Authorization: Bearer $SPINE_API_KEY",
        "from openai import OpenAI",
        "model=\"model-web\"",
        "/v1\", api_key=",
        "questions in words are not on for it",
    ] {
        assert!(how.contains(line), "{line} in {how}");
    }
    let off = sandbox.run(&["model", "use", "model-two"]).success().stdout;
    assert!(
        off.contains("is not served now. Turn serving on with 'spine model serve model-two'"),
        "{off}"
    );
    let info = sandbox
        .run(&["model", "info", "model-web"])
        .success()
        .stdout;
    assert!(
        info.contains("Questions in words") && info.contains("spine model use model-web"),
        "{info}"
    );

    // A question in words needs the model to answer them.
    let decisions_only = sandbox
        .run(&["model", "ask", "model-web", "What should I order?"])
        .failure(1);
    assert!(
        decisions_only.stderr.contains("answers decisions only"),
        "{}",
        decisions_only.stderr
    );
    sandbox.server.state().models[0]["serving"]["chat"] = json!(true);
    let answer = sandbox
        .run(&["model", "ask", "model-web", "What should I order?"])
        .success()
        .stdout;
    assert!(
        answer.contains("Order 3 cases: stock is low for the second day."),
        "{answer}"
    );
    assert!(
        answer.contains("{\"order_cases\":3}") && answer.contains("82%"),
        "{answer}"
    );
    let sent = sandbox.server.requests();
    let request = sent
        .iter()
        .rev()
        .find(|r| r.target == "/v1/chat/completions")
        .unwrap();
    let body: Value = serde_json::from_str(&request.body).unwrap();
    assert_eq!(
        body,
        json!({"model": "model-web", "messages": [{"role": "user", "content": "What should I order?"}]})
    );
    let unknown = sandbox
        .run(&["model", "ask", "model-other", "Hello"])
        .failure(1);
    assert!(
        unknown
            .stderr
            .contains("does not exist or you do not have access"),
        "{}",
        unknown.stderr
    );

    let disabled = sandbox
        .run(&["model", "disable", "model-web"])
        .success()
        .stdout;
    assert!(disabled.contains("is no longer served"), "{disabled}");
    assert!(sandbox
        .run(&["model", "list", "--served"])
        .success()
        .stdout
        .contains("No model is served now."));
    assert!(sandbox
        .run(&["model", "list"])
        .success()
        .stdout
        .contains("2 model(s)"));
}

#[test]
fn model_commands_need_a_credential() {
    let sandbox = Sandbox::new();
    for command in [
        vec!["model", "list"],
        vec!["model", "info", "model-1"],
        vec!["model", "decide", "model-1", "--state", "{}"],
    ] {
        let refused = sandbox.run(&command).failure(1);
        assert!(
            refused.stderr.contains("spine auth login"),
            "{}",
            refused.stderr
        );
    }
}

#[test]
fn run_commands_need_a_credential() {
    let sandbox = Sandbox::new();
    for command in [
        vec!["run", "list"],
        vec!["run", "info", "run-1"],
        vec!["run", "watch", "run-1"],
    ] {
        let refused = sandbox.run(&command).failure(1);
        assert!(
            refused.stderr.contains("spine auth login"),
            "{}",
            refused.stderr
        );
    }
}

#[test]
fn spine_alone_without_a_terminal_is_a_usage_error() {
    // At a terminal it opens the full-screen interface; piped, it stays what scripts expect.
    let sandbox = Sandbox::new();
    let outcome = sandbox.run(&[]).failure(2);
    assert!(outcome.stderr.contains("Usage"), "{}", outcome.stderr);
    assert!(outcome.stdout.is_empty(), "{}", outcome.stdout);
}

#[test]
fn catalog_prompt_and_run_override_are_public() {
    let sandbox = Sandbox::logged_in();
    let worlds = sandbox
        .run(&["-f", "json", "task", "worlds"])
        .success()
        .json();
    assert_eq!(
        worlds,
        json!({"worlds":[{"id":"city","name":"City","description":"Deliver parcels."}]})
    );
    let task = sandbox
        .run(&[
            "-f",
            "json",
            "task",
            "create",
            "--prompt",
            "Deliver quickly",
            "--world",
            "city",
        ])
        .success()
        .json();
    assert_eq!(task["goal"], "Deliver quickly");
    assert_eq!(task["world_id"], "city");
    assert!(task.get("precision").is_none());
    let run = sandbox
        .run(&[
            "-f",
            "json",
            "run",
            "start",
            task["id"].as_str().unwrap(),
            "--max-gpu-hours",
            "0.1",
            "--world",
            "town",
        ])
        .success()
        .json();
    assert_eq!(run["world_id"], "town");
    assert!(!run.to_string().contains("hidden"));
    assert!(!run.to_string().contains("lanes.so"));
    sandbox
        .run(&["task", "create", "--prompt", "one", "--goal", "two"])
        .failure(2);
    sandbox
        .run(&["task", "create", "--prompt", "one", "--world-id", "../bad"])
        .failure(1);
    let sent = sandbox.server.requests();
    let posts: Vec<Value> = sent
        .iter()
        .filter(|r| r.method == "POST")
        .map(|r| serde_json::from_str(&r.body).unwrap())
        .collect();
    assert_eq!(
        posts,
        vec![
            json!({"prompt":"Deliver quickly","world_id":"city"}),
            json!({"task_id":task["id"],"max_gpu_hours":"0.1","world_id":"town"})
        ]
    );
}

#[test]
fn review_model_list_info_and_mutations_do_not_expose_internals() {
    let sandbox = Sandbox::logged_in();
    let mut model = a_model("stock", "better", "off");
    model["algorithm"] = json!("hidden");
    model["serving"]["precision"] = json!("hidden");
    model["training"]["optimizer"] = json!("hidden");
    model["training"]["steps"] = json!({"device":"hidden"});
    model["evaluation"]["diagnostic"] = json!("hidden");
    model["input_schema"]["fields"]["debug"] = json!("/tmp/hidden");
    sandbox.server.state().models.push(model);
    sandbox.server.state().serving_open = true;
    for args in [
        vec!["list"],
        vec!["info", "stock"],
        vec!["rename", "stock", "Orders"],
        vec!["serve", "stock"],
        vec!["stop", "stock"],
    ] {
        let mut cmd = vec!["-f", "json", "model"];
        cmd.extend(args);
        let result = sandbox.run(&cmd).success();
        assert!(!result.stdout.contains("hidden"));
        let value = result.json();
        let m = value.pointer("/models/0").unwrap_or(&value);
        assert_eq!(m["evaluation"]["verdict"], "better");
        assert_eq!(m["output_schema"]["fields"]["order_cases"], "integer");
        assert!(m["input_schema"].is_null());
    }
}

#[test]
fn review_prompt_download_preserves_narrative_and_world() {
    let sandbox = Sandbox::logged_in();
    let raw = "Goal: Send orders\nSuccess: Fewer delays";
    sandbox
        .run(&["task", "create", "--prompt", raw, "--world", "city"])
        .success();
    sandbox.server.state().tasks[0]["prompt"] = json!(raw);
    let target = sandbox.path("prompt");
    sandbox
        .run(&["task", "download", "task-1", "-o", target.to_str().unwrap()])
        .success();
    let doc: Value = serde_json::from_str(&read(&target.join("task.json"))).unwrap();
    assert_eq!(doc["prompt"], raw);
    assert_eq!(doc["world_id"], "city");
    assert!(doc.get("goal").is_none());
}

#[test]
fn review_bad_prompt_never_sent_to_platform() {
    let sandbox = Sandbox::logged_in();
    let too_long = "ü".repeat(4001);
    sandbox
        .run(&["task", "create", "--prompt", &too_long])
        .failure(1);
    sandbox
        .run(&["task", "update", "task-1", "--prompt", "  "])
        .failure(1);
    assert!(sandbox.server.calls("/v1/tasks").is_empty());
}

// ------------------------------------------------------------ task import

struct StubProvider {
    url: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl StubProvider {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(&str, &str, &str, Option<&str>) -> (u16, Value) + Send + Sync + 'static,
    {
        let server = tiny_http::Server::http("127.0.0.1:0").expect("bind stub provider");
        let url = format!("http://{}", server.server_addr());
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !flag.load(std::sync::atomic::Ordering::Relaxed) {
                let Ok(Some(mut req)) = server.recv_timeout(std::time::Duration::from_millis(20))
                else {
                    continue;
                };
                let method = req.method().as_str().to_string();
                let target = req.url().to_string();
                let auth = req
                    .headers()
                    .iter()
                    .find(|h| h.field.equiv("Authorization") || h.field.equiv("X-Api-Key"))
                    .map(|h| h.value.as_str().to_string());
                let mut body = String::new();
                let _ = req.as_reader().read_to_string(&mut body);
                let (status, json_body) = handler(&method, &target, &body, auth.as_deref());
                let response = tiny_http::Response::from_string(json_body.to_string())
                    .with_status_code(status)
                    .with_header(
                        tiny_http::Header::from_bytes(
                            &b"Content-Type"[..],
                            &b"application/json"[..],
                        )
                        .unwrap(),
                    );
                let _ = req.respond(response);
            }
        });
        Self {
            url,
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for StubProvider {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[test]
fn task_import_langfuse_uploads_redacted_jsonl_and_summary_and_supports_local_export() {
    let provider = StubProvider::start(|method, target, _body, auth| {
        assert_eq!(method, "GET");
        // Basic base64("pk-lf-test:sk-lf-secret")
        assert_eq!(auth, Some("Basic cGstbGYtdGVzdDpzay1sZi1zZWNyZXQ="));
        if target.starts_with("/api/public/traces?") {
            return (
                200,
                json!({
                    "data": [
                        {
                            "id": "tr-1",
                            "timestamp": "2026-12-15T10:00:00Z",
                            "name": "router",
                            "sessionId": "s-1",
                            "tags": ["prod"],
                            "latency": 0.45,
                            "totalCost": 0.0012,
                            "input": {"text": "private user prompt"},
                            "output": {"route": "small"},
                            "observations": ["obs-1"],
                            "scores": ["sc-1"]
                        },
                        {
                            "id": "tr-2",
                            "timestamp": "2026-12-15T10:05:00Z",
                            "name": "router",
                            "tags": ["prod"],
                            "latency": 0.90,
                            "observations": [],
                            "scores": []
                        }
                    ],
                    "meta": {"page": 1, "limit": 20, "totalPages": 1, "totalItems": 2}
                }),
            );
        }
        if target == "/api/public/traces/tr-1" {
            return (
                200,
                json!({
                    "id": "tr-1",
                    "timestamp": "2026-12-15T10:00:00Z",
                    "name": "router",
                    "sessionId": "s-1",
                    "tags": ["prod"],
                    "latency": 0.45,
                    "totalCost": 0.0012,
                    "input": {"text": "private user prompt"},
                    "output": {"route": "small"},
                    "observations": [
                        {
                            "type": "GENERATION",
                            "name": "classify",
                            "model": "qwen3-8b",
                            "level": "DEFAULT",
                            "latency": 0.2,
                            "usageDetails": {"input": 100, "output": 15, "total": 115},
                            "calculatedTotalCost": 0.0004
                        }
                    ],
                    "scores": [
                        {"name": "resolved", "value": 1, "dataType": "BOOLEAN"},
                        {"name": "fix", "stringValue": "large", "dataType": "CORRECTION"}
                    ]
                }),
            );
        }
        (404, json!({"detail": "not found"}))
    });

    let sandbox = Sandbox::logged_in()
        .env("LANGFUSE_PUBLIC_KEY", "pk-lf-test")
        .env("LANGFUSE_SECRET_KEY", "sk-lf-secret")
        .env("LANGFUSE_HOST", &provider.url);
    a_task(&sandbox);
    let local_out = sandbox.path("lf.jsonl");
    let out = sandbox
        .run(&[
            "-f",
            "json",
            "task",
            "import",
            "langfuse",
            "task-web",
            "-o",
            local_out.to_str().unwrap(),
            "--tag",
            "prod",
            "--min-score",
            "resolved=1",
        ])
        .success();

    let payload = out.json();
    assert_eq!(payload["source"], "langfuse");
    assert_eq!(payload["records"], 1);
    assert_eq!(payload["files"].as_array().unwrap().len(), 2);
    // Provider keys never appear in output.
    assert!(!out.stdout.contains("sk-lf-secret"));
    assert!(!out.stderr.contains("sk-lf-secret"));

    // Local JSONL has 1 trace, redacted by default.
    let lines: Vec<Value> = read(&local_out)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["trace_id"], "tr-1");
    assert_eq!(lines[0]["scores"]["resolved"], 1);
    assert_eq!(lines[0]["spans"][0]["model"], "qwen3-8b");
    assert!(lines[0].get("input").is_none());
    assert!(lines[0].get("output").is_none());

    // Uploaded files exist on the task in data/ and knowledge/.
    let task_files = &sandbox.server.state().tasks[0]["files"];
    assert_eq!(task_files.as_array().unwrap().len(), 2);
    assert_eq!(task_files[0]["kind"], "data");
    assert_eq!(task_files[0]["name"], "langfuse_traces.jsonl");
    assert_eq!(task_files[1]["kind"], "knowledge");
    assert_eq!(task_files[1]["name"], "langfuse_traces_summary.md");

    // Local-only export works even without Spine credentials.
    let anon_out = sandbox.path("anon_lf.jsonl");
    Sandbox::new()
        .env("LANGFUSE_PUBLIC_KEY", "pk-lf-test")
        .env("LANGFUSE_SECRET_KEY", "sk-lf-secret")
        .env("LANGFUSE_HOST", &provider.url)
        .run(&[
            "task",
            "import",
            "langfuse",
            "-o",
            anon_out.to_str().unwrap(),
            "--include-io",
            "--only-scored",
        ])
        .success();
    let with_io: Value = serde_json::from_str(read(&anon_out).lines().next().unwrap()).unwrap();
    assert_eq!(with_io["input"]["text"], "private user prompt");
    assert_eq!(with_io["expected_output"], "large");
}

#[test]
fn task_import_langsmith_resolves_project_fetches_children_and_feedback() {
    let provider = StubProvider::start(|method, target, body, auth| {
        assert_eq!(auth, Some("lsv2_pt_test"));
        if method == "GET" && target.starts_with("/api/v1/sessions") {
            return (
                200,
                json!([{"id": "11111111-2222-3333-4444-555555555555", "name": "support-bot"}]),
            );
        }
        if method == "POST" && target == "/api/v1/runs/query" {
            let parsed: Value = serde_json::from_str(body).unwrap();
            if parsed.get("is_root") == Some(&json!(true)) {
                return (
                    200,
                    json!({
                        "runs": [{
                            "id": "run-root-1",
                            "name": "agent",
                            "run_type": "chain",
                            "status": "success",
                            "start_time": "2026-12-15T12:00:00Z",
                            "end_time": "2026-12-15T12:00:01Z",
                            "prompt_tokens": 50,
                            "completion_tokens": 10,
                            "total_tokens": 60,
                            "total_cost": 0.0003,
                            "tags": ["prod"],
                            "inputs": {"q": "help"},
                            "outputs": {"a": "done"},
                            "extra": {"metadata": {"thread_id": "th-9"}}
                        }],
                        "cursor": null
                    }),
                );
            }
            return (
                200,
                json!({
                    "runs": [{
                        "id": "run-child-1",
                        "name": "kb_lookup",
                        "run_type": "tool",
                        "status": "success",
                        "start_time": "2026-12-15T12:00:00Z",
                        "end_time": "2026-12-15T12:00:00.250Z"
                    }]
                }),
            );
        }
        if method == "GET" && target.starts_with("/api/v1/feedback") {
            return (
                200,
                json!([{
                    "id": "fb-1",
                    "run_id": "run-root-1",
                    "key": "resolved",
                    "score": 1.0,
                    "correction": {"action": "escalate"}
                }]),
            );
        }
        (404, json!({"detail": "not found"}))
    });

    let sandbox = Sandbox::logged_in()
        .env("LANGSMITH_API_KEY", "lsv2_pt_test")
        .env("LANGSMITH_ENDPOINT", &provider.url);
    a_task(&sandbox);
    let out_file = sandbox.path("ls.jsonl");
    let out = sandbox
        .run(&[
            "-f",
            "json",
            "task",
            "import",
            "langsmith",
            "task-web",
            "-o",
            out_file.to_str().unwrap(),
            "--project",
            "support-bot",
            "--tag",
            "prod",
            "--min-score",
            "resolved=1",
        ])
        .success();

    let payload = out.json();
    assert_eq!(payload["source"], "langsmith");
    assert_eq!(payload["records"], 1);
    let rec: Value = serde_json::from_str(read(&out_file).lines().next().unwrap()).unwrap();
    assert_eq!(rec["trace_id"], "run-root-1");
    assert_eq!(rec["session_id"], "th-9");
    assert_eq!(rec["scores"]["resolved"], 1.0);
    assert_eq!(rec["spans"][0]["type"], "tool");
    assert_eq!(rec["spans"][0]["name"], "kb_lookup");
    assert_eq!(rec["io_summary"]["has_correction"], true);
    assert!(rec.get("input").is_none());
}

#[test]
fn task_import_huggingface_paginates_rows_and_uploads_to_task() {
    let provider = StubProvider::start(|method, target, _body, auth| {
        assert_eq!(method, "GET");
        assert_eq!(auth, Some("Bearer hf_secret_test"));
        if target.starts_with("/splits?") {
            return (
                200,
                json!({"splits": [{"dataset": "gradiated/yoda", "config": "default", "split": "train"}]}),
            );
        }
        if target.starts_with("/rows?") && target.contains("offset=0") {
            return (
                200,
                json!({
                    "num_rows_total": 3,
                    "rows": [
                        {"row_idx": 0, "row": {"state": "low", "action": 1, "reward": 2.5}},
                        {"row_idx": 1, "row": {"state": "high", "action": 0, "reward": 1.0}},
                        {"row_idx": 2, "row": {"state": "mid", "action": 2, "reward": 3.0}}
                    ]
                }),
            );
        }
        if target.starts_with("/info?") {
            return (
                200,
                json!({"dataset_info": {"description": "Example routing dataset"}}),
            );
        }
        (404, json!({"error": "not found"}))
    });

    let sandbox = Sandbox::logged_in()
        .env("HF_TOKEN", "hf_secret_test")
        .env("HF_DATASETS_SERVER_URL", &provider.url);
    a_task(&sandbox);
    let out_file = sandbox.path("hf.jsonl");
    let out = sandbox
        .run(&[
            "-f",
            "json",
            "task",
            "import",
            "hf",
            "gradiated/yoda",
            "task-web",
            "-o",
            out_file.to_str().unwrap(),
            "--split",
            "train",
            "--limit",
            "2",
        ])
        .success();

    let payload = out.json();
    assert_eq!(payload["source"], "huggingface");
    assert_eq!(payload["records"], 2);
    assert_eq!(payload["stats"]["config"], "default");
    assert_eq!(payload["stats"]["split"], "train");
    assert!(!out.stdout.contains("hf_secret_test"));
    let task_files = &sandbox.server.state().tasks[0]["files"];
    assert_eq!(task_files[0]["name"], "gradiated_yoda_train.jsonl");
    assert_eq!(task_files[1]["name"], "gradiated_yoda_train_summary.md");
}

#[test]
fn task_import_refuses_plain_http_remote_provider() {
    let sandbox = Sandbox::new()
        .env("LANGFUSE_PUBLIC_KEY", "pk")
        .env("LANGFUSE_SECRET_KEY", "sk");
    let out_path = sandbox.path("x.jsonl");
    let out = sandbox
        .run(&[
            "task",
            "import",
            "langfuse",
            "-o",
            out_path.to_str().unwrap(),
            "--host",
            "http://example.com",
        ])
        .failure(1);
    assert!(out.stderr.contains("unencrypted"));
}

// ---------------------------------------------------------------- github

#[test]
fn github_coauthor_works_offline_in_table_and_json() {
    let sandbox = Sandbox::new();
    let plain = sandbox.run(&["github", "coauthor"]).success();
    assert_eq!(
        plain.stdout.trim(),
        "Co-authored-by: mythein[bot] <370317400+mythein[bot]@users.noreply.github.com>"
    );
    let as_json = sandbox
        .run(&["github", "coauthor", "-f", "json"])
        .success()
        .json();
    assert_eq!(as_json["bot_login"], "mythein[bot]");
    assert_eq!(as_json["bot_id"], 370_317_400);
    assert!(sandbox.server.requests().is_empty());
}

#[test]
fn github_connect_polls_until_completed_and_reports_failures() {
    let sandbox = Sandbox::logged_in().env("SPINE_NO_BROWSER", "1");
    sandbox.server.state().pending_answers = 2;

    let out = sandbox
        .run(&["github", "connect", "--no-browser"])
        .success();
    assert!(out
        .stderr
        .contains("https://github.com/apps/mythein/installations/new?state="));
    assert!(out
        .stdout
        .contains("Connected GitHub organization 'acme-ai'"));
    assert!(out.stdout.contains("Synced 1 accessible repo(s)"));

    let st = sandbox
        .run(&["github", "status", "-f", "json"])
        .success()
        .json();
    assert_eq!(st["connected"], true);
    assert_eq!(st["active_installation_id"], 3003);

    // Failed connect surfaces server error cleanly.
    sandbox.server.state().pending_answers = 0;
    sandbox.server.state().github_connect_error = Some("Org admin approval required.".into());
    let fail = sandbox
        .run(&["github", "connect", "--no-browser"])
        .failure(1);
    assert!(fail.stderr.contains("GitHub connection failed"));
    assert!(fail.stderr.contains("Org admin approval required."));
}

#[test]
fn github_status_orgs_repos_select_manage_and_disconnect_flow() {
    let sandbox = Sandbox::logged_in().env("SPINE_NO_BROWSER", "1");
    sandbox.server.state().seed_github();

    // Status table & JSON show connected org and selected repos.
    let status = sandbox.run(&["github", "status"]).success();
    assert!(status.stdout.contains("Connected"));
    assert!(status.stdout.contains("mythein[bot]"));
    assert!(status.stdout.contains("warpdotdev"));
    assert!(status.stdout.contains("warpdotdev/docs-internal"));

    // Orgs list and orgs use switch active org.
    let orgs = sandbox.run(&["github", "orgs"]).success();
    assert!(orgs.stdout.contains("warpdotdev"));
    assert!(orgs.stdout.contains("mythein"));

    let switched = sandbox.run(&["github", "orgs", "use", "mythein"]).success();
    assert!(switched
        .stdout
        .contains("Active GitHub organization set to 'mythein'"));

    // Switch back by numeric installation ID.
    let back = sandbox
        .run(&["github", "orgs", "use", "1001", "-f", "json"])
        .success()
        .json();
    assert_eq!(back["active_installation_id"], 1001);

    // Repos search, selected filter, and --refresh sync.
    let filtered = sandbox
        .run(&["github", "repos", "--search", "internal", "-f", "json"])
        .success()
        .json();
    assert_eq!(filtered["repos"].as_array().unwrap().len(), 1);
    assert_eq!(
        filtered["repos"][0]["full_name"],
        "warpdotdev/docs-internal"
    );

    let selected = sandbox.run(&["github", "repos", "--selected"]).success();
    assert!(selected.stdout.contains("warpdotdev/docs"));
    assert!(!selected.stdout.contains("legacy-sdk"));

    sandbox.server.state().github_sync_added_repo = Some(json!({
        "repo_id": 104,
        "installation_id": 1001,
        "full_name": "warpdotdev/factory-core",
        "name": "factory-core",
        "owner_login": "warpdotdev",
        "default_branch": "main",
        "private": true,
        "archived": false,
        "html_url": "https://github.com/warpdotdev/factory-core",
        "is_selected": false,
        "synced_at": "2026-12-17T10:10:00Z",
    }));
    let refreshed = sandbox
        .run(&["github", "repos", "--refresh", "-f", "json"])
        .success()
        .json();
    assert_eq!(refreshed["total_count"], 4);
    assert_eq!(refreshed["selected_count"], 2);

    // Select with --add, --remove, replace, and --clear (including short repo name).
    let added = sandbox
        .run(&["github", "select", "--add", "factory-core", "-f", "json"])
        .success()
        .json();
    assert_eq!(added["selected_count"], 3);

    let removed = sandbox
        .run(&[
            "github",
            "select",
            "--remove",
            "warpdotdev/docs-internal",
            "-f",
            "json",
        ])
        .success()
        .json();
    assert_eq!(removed["selected_count"], 2);

    let cleared = sandbox
        .run(&["github", "select", "--clear", "-f", "json"])
        .success()
        .json();
    assert_eq!(cleared["selected_count"], 0);

    // Manage prints the GitHub installation settings URL.
    let manage = sandbox.run(&["github", "manage", "--no-browser"]).success();
    assert!(manage
        .stdout
        .contains("https://github.com/organizations/warpdotdev/settings/installations/1001"));

    // Disconnect prompts without --yes and preserves on 'n'; disconnects on --yes and promotes mythein.
    let kept = sandbox
        .run_with_input(&["github", "disconnect"], "n\n")
        .success();
    assert!(kept.stderr.contains("Nothing was disconnected."));

    let disc = sandbox
        .run(&["github", "disconnect", "--yes", "-f", "json"])
        .success()
        .json();
    assert_eq!(disc["disconnected_installation_id"], 1001);
    assert_eq!(disc["active_installation_id"], 2002);
    assert_eq!(disc["connected"], true);
}
