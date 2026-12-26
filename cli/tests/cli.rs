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

    // It was verified with the key itself, then synced legal consent best-effort.
    let requests = sandbox.server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].target, "/v1/auth/apikey/me");
    assert_eq!(requests[0].api_key.as_deref(), Some(VALID_KEY));
    assert_eq!(requests[1].method, "POST");
    assert_eq!(requests[1].target, "/v1/auth/legal/accept");
    assert_eq!(requests[1].api_key.as_deref(), Some(VALID_KEY));
    let legal_body: Value = serde_json::from_str(&requests[1].body).unwrap();
    assert_eq!(
        legal_body,
        json!({"version": "2026-12-19", "surface": "cli"})
    );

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
        "Error: Already logged in\nRun 'spine auth logout' before logging in again, or pass '--add' to store another organization's API key.\n"
    );
    assert_eq!(read(&sandbox.credentials_file()), before);
    // After the initial login's 2 calls, only the stored key is checked; the new one is not read.
    let requests = sandbox.server.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[2].target, "/v1/auth/apikey/me");
    assert_eq!(requests[2].api_key.as_deref(), Some(VALID_KEY));
}

/// A sandbox with two stored credentials, the default one no longer accepted by the server.
fn with_a_rejected_default() -> Sandbox {
    let sandbox = Sandbox::new();
    let file = sandbox.credentials_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let record = |key: &str, name: &str| json!({"type": "manual", "key": key, "name": name});
    let stored = json!({
        "version": 1,
        "default": "old-id",
        "keys": {
            "old-id": record("expired-key", "old-laptop"),
            "other-id": record("other-key", "other-lab"),
        }
    });
    std::fs::write(&file, stored.to_string()).unwrap();
    sandbox
}

#[test]
fn login_replaces_a_stored_key_the_server_rejects() {
    let sandbox = with_a_rejected_default();
    // The error a command shows sends the user to 'spine auth login'...
    let refused = sandbox.run(&["auth", "whoami"]).failure(1);
    assert!(
        refused
            .stderr
            .contains("log in again with 'spine auth login'"),
        "{}",
        refused.stderr
    );

    // ...which takes the new key and forgets the old one, and only that one.
    let outcome = sandbox
        .run_with_input(&["auth", "login"], &format!("{VALID_KEY}\n"))
        .success();
    assert!(outcome.stdout.starts_with(
        "The stored API key 'old-laptop' is no longer accepted. Log in with a new one to replace it.\n"
    ));
    assert!(outcome
        .stdout
        .ends_with("Removed the old API key 'old-laptop' from this machine.\n"));
    assert!(!outcome.stdout.contains("expired-key") && !outcome.stderr.contains("expired-key"));
    let stored: Value = serde_json::from_str(&read(&sandbox.credentials_file())).unwrap();
    assert_eq!(stored["default"], mock::KEY_ID);
    let ids: Vec<&String> = stored["keys"].as_object().unwrap().keys().collect();
    assert_eq!(ids, [mock::KEY_ID, "other-id"]);
    sandbox.run(&["auth", "whoami"]).success();
}

#[test]
fn login_keeps_the_rejected_key_until_a_new_one_is_accepted() {
    let sandbox = with_a_rejected_default();
    let before = read(&sandbox.credentials_file());
    let outcome = sandbox
        .run_with_input(&["auth", "login"], "also-wrong\n")
        .failure(1);
    assert!(outcome.stderr.contains("Could not validate the API key"));
    assert_eq!(read(&sandbox.credentials_file()), before);
}

#[test]
fn login_does_not_replace_a_key_it_could_not_check() {
    // Nothing listens there: the stored key may well be good.
    let sandbox = with_a_rejected_default().env("SPINE_BASE_URL", "http://127.0.0.1:9");
    let before = read(&sandbox.credentials_file());
    let outcome = sandbox
        .run_with_input(&["auth", "login"], &format!("{VALID_KEY}\n"))
        .failure(1);
    assert!(outcome.stderr.contains("Already logged in"));
    assert_eq!(read(&sandbox.credentials_file()), before);
}

#[test]
fn login_add_list_switch_and_org_commands() {
    let sandbox = Sandbox::logged_in();
    // --add stores without refusing when already logged in.
    sandbox
        .run_with_input(&["auth", "login", "--add"], &format!("{VALID_KEY}\n"))
        .success();

    let listed = sandbox.run(&["--json", "auth", "list"]).success().json();
    assert_eq!(listed["credentials"].as_array().unwrap().len(), 1);
    assert!(listed["credentials"][0].get("key").is_none());

    let switched = sandbox
        .run(&["auth", "switch", "Example Lab"])
        .success()
        .stdout;
    assert!(switched.contains("Example Lab"), "{switched}");

    let info = sandbox.run(&["org", "info"]).success().stdout;
    assert!(
        info.contains("Example Lab") && info.contains("owner"),
        "{info}"
    );

    let orgs = sandbox.run(&["org", "list"]).success().stdout;
    assert!(orgs.contains("Example Lab"), "{orgs}");

    let members = sandbox.run(&["org", "members"]).success().stdout;
    assert!(members.contains("ada@example.com"), "{members}");

    let invite = sandbox
        .run(&["org", "invite", "bob@example.com", "--role", "member"])
        .success()
        .stdout;
    assert!(
        invite.contains("https://cerebellar.si/invite/tok_test_1234567890"),
        "{invite}"
    );

    let revoked = sandbox
        .run(&["org", "revoke-invite", "inv-0001"])
        .success()
        .stdout;
    assert!(revoked.contains("Revoked invitation inv-0001"), "{revoked}");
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
        "Credentials available: yes\nSpine accessible: yes\nOrganization: Example Lab\n"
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
        "org_name": "Example Lab",
        "legal_accepted_version": null,
        "legal_accepted_at": null,
        "required_legal_version": "2026-12-19"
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
        vec!["project", "list"],
        vec!["experience", "list"],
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
    assert!(table.stdout.starts_with("3 billing plan(s)\n"));
    for expected in ["#1", "#2", "#3", "yes", "no"] {
        assert!(table.stdout.contains(expected), "{}", table.stdout);
    }
    assert!(
        !table.stdout.to_lowercase().contains("gpu"),
        "{}",
        table.stdout
    );
    let document = sandbox
        .run(&["billing", "prices", "-f", "json"])
        .success()
        .json();
    assert_eq!(document["prices"].as_array().unwrap().len(), 3);
    assert_eq!(document["prices"][0]["active"], true);
    assert!(document["prices"][0].get("gpu_type").is_none());
    assert!(document["prices"][0]
        .get("usd_micros_per_gpu_hour")
        .is_none());
    assert!(document["prices"][0].get("usd_per_gpu_hour").is_none());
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
        "sess-0001",
        "ada@example.com",
        "1.250000",
    ] {
        assert!(outcome.stdout.contains(expected), "{}", outcome.stdout);
    }
    assert!(
        !outcome.stdout.to_lowercase().contains("gpu"),
        "{}",
        outcome.stdout
    );
    assert!(outcome.stdout.ends_with("Total: 4.00 USD\n"));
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
    assert!(rows[0].get("gpu_milliseconds").is_none());
    assert!(rows[0].get("gpu_hours").is_none());
    assert!(rows[0].get("gpu_type").is_none());
    assert!(rows[0].get("usd_per_gpu_hour").is_none());
    assert_eq!(rows[0]["cost_micros"], 2_500_000);
    assert_eq!(rows[2]["base_model"], Value::Null);
    assert_eq!(rows[2]["cost_usd"], "0.250000");
}

#[test]
fn usage_csv_goes_to_standard_output_or_a_file() {
    let sandbox = Sandbox::logged_in();
    let expected = format!(
        "hour,usage_type,base_model,session_id,user_id,user_email,cost_micros,cost_usd\n\
         2026-12-01T00:00:00Z,training,example/base-model,sess-0001,{user},ada@example.com,2500000,2.500000\n\
         2026-12-01T01:00:00Z,training,example/base-model,sess-0001,{user},ada@example.com,1250000,1.250000\n\
         2026-12-01T01:00:00Z,sampling,,,{user},ada@example.com,250000,0.250000\n",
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
fn ids_are_percent_encoded_in_request_paths() {
    let sandbox = Sandbox::logged_in();
    sandbox.run(&["experience", "status", "a b/c"]).failure(1);
    assert_eq!(
        sandbox.server.calls("/v1/experiences"),
        ["GET /v1/experiences/a%20b%2Fc/status"]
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

#[test]
fn spine_alone_without_a_terminal_is_a_usage_error() {
    // At a terminal it opens the full-screen interface; piped, it stays what scripts expect.
    let sandbox = Sandbox::new();
    let outcome = sandbox.run(&[]).failure(2);
    assert!(outcome.stderr.contains("Usage"), "{}", outcome.stderr);
    assert!(outcome.stdout.is_empty(), "{}", outcome.stdout);
}

fn a_task(sandbox: &Sandbox) {
    sandbox.server.state().tasks.push(json!({
        "id": "task-web", "name": "Order dispatch", "goal": "Assign orders to vehicles.",
        "created_via": "console", "created_by": "ada@example.com", "files": [],
    }));
}

// ------------------------------------------------------ experience import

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
fn experience_import_langfuse_uploads_redacted_jsonl_and_summary_and_supports_local_export() {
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
            "experience",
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
    assert_eq!(task_files[1]["kind"], "context");
    assert_eq!(task_files[1]["name"], "langfuse_traces_summary.md");

    // Local-only export works even without Spine credentials.
    let anon_out = sandbox.path("anon_lf.jsonl");
    Sandbox::new()
        .env("LANGFUSE_PUBLIC_KEY", "pk-lf-test")
        .env("LANGFUSE_SECRET_KEY", "sk-lf-secret")
        .env("LANGFUSE_HOST", &provider.url)
        .run(&[
            "experience",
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
fn experience_import_langsmith_resolves_project_fetches_children_and_feedback() {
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
            "experience",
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
fn experience_import_huggingface_paginates_rows_and_uploads_to_task() {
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
            "experience",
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
fn experience_import_refuses_plain_http_remote_provider() {
    let sandbox = Sandbox::new()
        .env("LANGFUSE_PUBLIC_KEY", "pk")
        .env("LANGFUSE_SECRET_KEY", "sk");
    let out_path = sandbox.path("x.jsonl");
    let out = sandbox
        .run(&[
            "experience",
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

// ---------------------------------------------------------------- update

#[test]
fn update_check_ignores_desktop_releases_and_reports_semver() {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    let target = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "x86_64") => "x86_64-unknown-linux-musl",
        ("linux", "aarch64") => "aarch64-unknown-linux-musl",
        _ => return,
    };

    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = hits.clone();
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}/releases", server.server_addr());
    let releases = json!([
        {
            "tag_name": "desktop-v9.9.9",
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": format!("spine-{target}.tar.gz"), "browser_download_url": "https://example.com/d.tar.gz"},
                {"name": format!("spine-{target}.tar.gz.sha256"), "browser_download_url": "https://example.com/d.sha256"}
            ]
        },
        {
            "tag_name": "v9.0.0",
            "draft": true,
            "prerelease": false,
            "assets": [
                {"name": format!("spine-{target}.tar.gz"), "browser_download_url": "https://example.com/draft.tar.gz"},
                {"name": format!("spine-{target}.tar.gz.sha256"), "browser_download_url": "https://example.com/draft.sha256"}
            ]
        },
        {
            "tag_name": "v8.0.0",
            "draft": false,
            "prerelease": true,
            "assets": [
                {"name": format!("spine-{target}.tar.gz"), "browser_download_url": "https://example.com/pre.tar.gz"},
                {"name": format!("spine-{target}.tar.gz.sha256"), "browser_download_url": "https://example.com/pre.sha256"}
            ]
        },
        {
            "tag_name": "v99.0.0",
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": format!("spine-{target}.tar.gz"), "browser_download_url": "https://example.com/v99.tar.gz"},
                {"name": format!("spine-{target}.tar.gz.sha256"), "browser_download_url": "https://example.com/v99.sha256"}
            ]
        }
    ])
    .to_string();

    let handle = std::thread::spawn(move || {
        for _ in 0..2 {
            let Ok(req) = server.recv() else { break };
            hits_srv.fetch_add(1, Ordering::SeqCst);
            let _ = req.respond(tiny_http::Response::from_string(releases.clone()));
        }
    });

    let sandbox = Sandbox::new().env("SPINE_UPDATE_URL", &url);

    let table = sandbox.run(&["update", "--check"]).success();
    assert!(table.stdout.contains("v99.0.0"), "{}", table.stdout);
    assert!(!table.stdout.contains("desktop-v9.9.9"), "{}", table.stdout);

    let json_out = sandbox
        .run(&["--json", "update", "--check"])
        .success()
        .json();
    assert_eq!(json_out["latest_version"], "99.0.0");
    assert_eq!(json_out["update_available"], true);
    assert_eq!(json_out["updated"], false);
    assert_eq!(json_out["target"], target);

    let _ = handle.join();
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

#[test]
fn update_auto_check_is_suppressed_for_mcp_version_and_json_modes() {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = hits.clone();
    let server = Arc::new(tiny_http::Server::http("127.0.0.1:0").unwrap());
    let url = format!("http://{}/releases", server.server_addr());
    let server_bg = server.clone();
    let handle = std::thread::spawn(move || {
        while let Ok(req) = server_bg.recv() {
            hits_srv.fetch_add(1, Ordering::SeqCst);
            let _ = req.respond(tiny_http::Response::empty(500));
        }
    });

    let sandbox = Sandbox::logged_in().env("SPINE_UPDATE_URL", &url);

    // `spine version` produces zero update requests and clean output.
    let ver = sandbox.run(&["version"]).success();
    assert!(ver.stdout.starts_with("spine "));
    assert!(ver.stderr.is_empty(), "unexpected stderr: {}", ver.stderr);

    // `--json` commands produce zero update requests and clean JSON.
    let who = sandbox.run(&["--json", "auth", "whoami"]).success();
    let _: Value = who.json();
    assert!(who.stderr.is_empty(), "unexpected stderr: {}", who.stderr);

    // `spine mcp` produces zero update requests and valid JSON-RPC initialize output.
    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#;
    let mcp = sandbox
        .run_with_input(&["mcp"], &format!("{init}\n"))
        .success();
    let rpc: Value = serde_json::from_str(mcp.stdout.trim()).unwrap();
    assert_eq!(rpc["id"], 1);
    assert!(mcp.stderr.is_empty(), "unexpected stderr: {}", mcp.stderr);

    server.unblock();
    let _ = handle.join();
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}

// ------------------------------------------------------------ files from before the rename

/// `credentials.json` and `consent.json` as `spine` 0.13.5 wrote them.
#[test]
fn a_sign_in_and_consent_saved_by_0_13_5_are_read_as_before() {
    let sandbox = Sandbox::unaccepted();
    let consent = "{\n  \"accepted_version\": \"2026-12-19\",\n  \"accepted_at\": \"2026-12-26T10:25:57Z\"\n}\n";
    let credentials = format!(
        r#"{{
  "version": 1,
  "default": "5f0c1b1e-0000-4000-8000-0000000000aa",
  "keys": {{
    "5f0c1b1e-0000-4000-8000-0000000000aa": {{
      "type": "manual",
      "key": "{VALID_KEY}",
      "name": "spine-cli-mock",
      "note": "Created for the mock server",
      "details": {{
        "org_details": {{"id": "0a000000-0000-4000-8000-00000000000a", "name": "Example Lab"}},
        "user_details": {{"id": "0b000000-0000-4000-8000-00000000000b", "email": "ada@example.com"}}
      }}
    }}
  }}
}}
"#
    );
    std::fs::create_dir_all(sandbox.consent_file().parent().unwrap()).unwrap();
    std::fs::write(sandbox.consent_file(), consent).unwrap();
    std::fs::write(sandbox.credentials_file(), &credentials).unwrap();

    let outcome = sandbox.run(&["auth", "status"]).success();
    assert!(outcome.stdout.contains("Example Lab"), "{}", outcome.stdout);
    assert!(!outcome.stderr.contains("Terms not accepted"));
    assert_eq!(support::read(&sandbox.consent_file()), consent);
    assert_eq!(support::read(&sandbox.credentials_file()), credentials);
}

// ------------------------------------------------------------ legal consent

#[test]
fn unaccepted_cli_fails_closed_for_operational_commands_and_auth_login() {
    let sandbox = Sandbox::unaccepted().env("SPINE_API_KEY", VALID_KEY);

    for args in [
        &["auth", "login"][..],
        &["auth", "status"][..],
        &["auth", "whoami"][..],
        &["auth", "list"][..],
        &["project", "list"][..],
        &["experience", "list"][..],
        &["usage"][..],
        &["org", "list"][..],
        &["billing", "balance"][..],
    ] {
        let outcome = sandbox.run(args).failure(1);
        assert!(
            outcome.stderr.contains("Terms not accepted"),
            "{args:?} stderr: {}",
            outcome.stderr
        );
        assert!(
            outcome.stderr.contains("https://cerebellar.si/terms"),
            "{args:?} stderr: {}",
            outcome.stderr
        );
        assert!(
            outcome.stderr.contains("https://cerebellar.si/privacy"),
            "{args:?} stderr: {}",
            outcome.stderr
        );
        assert!(
            outcome.stderr.contains("--accept-terms"),
            "{args:?} stderr: {}",
            outcome.stderr
        );
        assert!(
            outcome.stderr.contains("SPINE_ACCEPT_TERMS=2026-12-19"),
            "{args:?} stderr: {}",
            outcome.stderr
        );
    }

    assert!(sandbox.server.requests().is_empty());
    assert!(!sandbox.consent_file().exists());
}

#[test]
fn exempt_commands_still_work_without_legal_consent() {
    let sandbox = Sandbox::unaccepted();

    sandbox.run(&["--help"]).success();
    sandbox.run(&["--version"]).success();
    sandbox.run(&["version"]).success();
    sandbox.run(&["update", "--help"]).success();

    // `spine auth logout` removes a stored key without requiring consent.
    std::fs::create_dir_all(sandbox.credentials_file().parent().unwrap()).unwrap();
    std::fs::write(
        sandbox.credentials_file(),
        json!({
            "version": 1,
            "default": mock::KEY_ID,
            "keys": {
                mock::KEY_ID: {
                    "type": "manual",
                    "key": VALID_KEY,
                    "name": "spine-cli-mock"
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let out = sandbox.run(&["auth", "logout"]).success();
    assert!(out.stdout.contains("Removed credential 'spine-cli-mock'"));
    assert!(!sandbox.consent_file().exists());
}

#[test]
fn accept_terms_flag_and_env_persist_consent_and_sync_backend() {
    let sandbox = Sandbox::unaccepted().env("SPINE_API_KEY", VALID_KEY);

    // Wrong version in SPINE_ACCEPT_TERMS fails closed.
    let bad_env = Sandbox::unaccepted()
        .env("SPINE_API_KEY", VALID_KEY)
        .env("SPINE_ACCEPT_TERMS", "2025-01-01");
    bad_env.run(&["auth", "whoami"]).failure(1);
    assert!(!bad_env.consent_file().exists());
    assert!(bad_env.server.requests().is_empty());

    // `--accept-terms` writes consent.json (0600), calls POST /v1/auth/legal/accept, and proceeds.
    let who = sandbox
        .run(&["--accept-terms", "--json", "auth", "whoami"])
        .success()
        .json();
    assert_eq!(who["email"], mock::USER_EMAIL);

    let consent_path = sandbox.consent_file();
    assert!(consent_path.is_file());
    let stored: Value = serde_json::from_str(&read(&consent_path)).unwrap();
    assert_eq!(stored["accepted_version"], "2026-12-19");
    assert!(stored["accepted_at"].as_str().unwrap().ends_with('Z'));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&consent_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    assert_eq!(
        sandbox.server.calls("/v1/auth"),
        ["POST /v1/auth/legal/accept", "GET /v1/auth/whoami"]
    );
    let accept_req = sandbox
        .server
        .requests()
        .into_iter()
        .find(|r| r.target == "/v1/auth/legal/accept")
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&accept_req.body).unwrap(),
        json!({"version": "2026-12-19", "surface": "cli"})
    );

    // Subsequent commands succeed without needing --accept-terms again and don't re-post.
    sandbox.run(&["auth", "whoami"]).success();
    assert_eq!(sandbox.server.calls("/v1/auth/legal/accept").len(), 1);
}

#[test]
fn consent_file_follows_spine_credentials_file_parent_directory() {
    let sandbox = Sandbox::unaccepted().env("SPINE_ACCEPT_TERMS", "2026-12-19");
    let custom_creds = sandbox.path("custom-state/creds.json");
    let sandbox = sandbox.env("SPINE_CREDENTIALS_FILE", custom_creds.to_str().unwrap());

    sandbox
        .run_with_input(&["auth", "login"], &format!("{VALID_KEY}\n"))
        .success();

    let expected_consent = sandbox.path("custom-state/consent.json");
    assert!(expected_consent.is_file());
    assert!(!sandbox.consent_file().exists());
    let stored: Value = serde_json::from_str(&read(&expected_consent)).unwrap();
    assert_eq!(stored["accepted_version"], "2026-12-19");
}
