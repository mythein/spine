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
            "Create an API key: https://console.example/platform/keys/new?name=spine-cli-"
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
        "yes (rank 32)",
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
    assert_eq!(document["lora_rank"], 32);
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
