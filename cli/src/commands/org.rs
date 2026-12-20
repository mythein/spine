//! `spine org`: inspect organizations, teammates, and team invitations.

use serde_json::{json, Value};

use crate::cli::OrgCommand;
use crate::commands::api_client;
use crate::config::Settings;
use crate::error::{CliError, Result};
use crate::http::ApiClient;
use crate::output::{cell, format_time, out, print_json, Format, TableView};

pub fn run(command: OrgCommand, format: Format, settings: &Settings) -> Result<()> {
    let client = api_client(settings)?;
    match command {
        OrgCommand::Info => info(&client, format),
        OrgCommand::List => list(&client, format),
        OrgCommand::Members => members(&client, format),
        OrgCommand::Invite { email, role } => invite(&client, &email, &role, format),
        OrgCommand::RevokeInvite { invite_id } => revoke_invite(&client, &invite_id, format),
    }
}

fn active_org_id(client: &ApiClient) -> Result<String> {
    let who = client.get_json(&["v1", "auth", "whoami"], &[])?;
    who.get("org_id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| CliError::new("Could not determine the active organization ID"))
}

fn info(client: &ApiClient, format: Format) -> Result<()> {
    let response = client.get_json(&["v1", "orgs"], &[])?;
    let active = response
        .get("organizations")
        .and_then(Value::as_array)
        .and_then(|orgs| {
            orgs.iter()
                .find(|o| o.get("active").and_then(Value::as_bool) == Some(true))
                .or_else(|| orgs.first())
        })
        .cloned();
    let Some(org) = active else {
        return Err(CliError::new("No active organization was returned"));
    };
    match format {
        Format::Json => print_json(&org),
        Format::Table => {
            let mut view = TableView::properties("Active organization");
            view.property("Name", cell(org.get("name"), "-"));
            view.property("ID", cell(org.get("id"), "-"));
            view.property("Type", cell(org.get("kind"), "-"));
            view.property("Role", cell(org.get("role"), "-"));
            view.property("Members", cell(org.get("member_count"), "-"));
            view.print();
        }
    }
    Ok(())
}

fn list(client: &ApiClient, format: Format) -> Result<()> {
    let response = client.get_json(&["v1", "orgs"], &[])?;
    match format {
        Format::Json => print_json(&response),
        Format::Table => {
            let orgs = response
                .get("organizations")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if orgs.is_empty() {
                out("No organizations found.");
            } else {
                let mut view = TableView::new(&["Active", "Name", "Type", "Role", "Members", "ID"]);
                for org in orgs {
                    let active = if org.get("active").and_then(Value::as_bool) == Some(true) {
                        "*"
                    } else {
                        ""
                    };
                    view.row([
                        active.to_string(),
                        cell(org.get("name"), "-"),
                        cell(org.get("kind"), "-"),
                        cell(org.get("role"), "-"),
                        cell(org.get("member_count"), "-"),
                        cell(org.get("id"), "-"),
                    ]);
                }
                view.print();
            }
            let invites = response
                .get("pending_invitations")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if !invites.is_empty() {
                out("");
                let mut view = TableView::new(&[
                    "Organization",
                    "Role",
                    "Invited by",
                    "Expires",
                    "Invitation ID",
                ])
                .titled("Pending invitations");
                for inv in invites {
                    let by = inv
                        .get("invited_by_email")
                        .and_then(Value::as_str)
                        .or_else(|| inv.get("invited_by_name").and_then(Value::as_str))
                        .unwrap_or("-");
                    view.row([
                        cell(inv.get("organization_name"), "-"),
                        cell(inv.get("role"), "-"),
                        by.to_string(),
                        format_time(&cell(inv.get("expires_at"), "")),
                        cell(inv.get("id"), "-"),
                    ]);
                }
                view.print();
            }
        }
    }
    Ok(())
}

fn members(client: &ApiClient, format: Format) -> Result<()> {
    let org_id = active_org_id(client)?;
    let response = client.get_json(&["v1", "orgs", &org_id, "members"], &[])?;
    match format {
        Format::Json => print_json(&response),
        Format::Table => {
            let org_name = response
                .pointer("/organization/name")
                .and_then(Value::as_str)
                .unwrap_or("Organization");
            let members = response
                .get("members")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let mut view = TableView::new(&["Email", "Name", "Role", "Joined", "You"])
                .titled(format!("Members · {org_name}"));
            for m in members {
                let is_you = if m.get("is_you").and_then(Value::as_bool) == Some(true) {
                    "yes"
                } else {
                    ""
                };
                view.row([
                    cell(m.get("email"), "-"),
                    cell(m.get("name"), "-"),
                    cell(m.get("role"), "-"),
                    format_time(&cell(m.get("joined_at"), "")),
                    is_you.to_string(),
                ]);
            }
            view.print();

            let invites = response
                .get("invitations")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if !invites.is_empty() {
                out("");
                let mut inv_view = TableView::new(&["Email", "Role", "Expires", "Invitation ID"])
                    .titled("Pending invitations");
                for inv in invites {
                    inv_view.row([
                        cell(inv.get("email"), "-"),
                        cell(inv.get("role"), "-"),
                        format_time(&cell(inv.get("expires_at"), "")),
                        cell(inv.get("id"), "-"),
                    ]);
                }
                inv_view.print();
            }
        }
    }
    Ok(())
}

fn invite(client: &ApiClient, email: &str, role: &str, format: Format) -> Result<()> {
    let org_id = active_org_id(client)?;
    let response = client.send_json(
        "POST",
        &["v1", "orgs", &org_id, "invitations"],
        Some(&json!({ "email": email, "role": role })),
    )?;
    match format {
        Format::Json => print_json(&response),
        Format::Table => {
            let invited = cell(response.pointer("/invitation/email"), email);
            let assigned = cell(response.pointer("/invitation/role"), role);
            let url = cell(response.get("invite_url"), "");
            out(format!("Invited {invited} as {assigned}."));
            if !url.is_empty() {
                out(format!("Invite link: {url}"));
            }
        }
    }
    Ok(())
}

fn revoke_invite(client: &ApiClient, invite_id: &str, format: Format) -> Result<()> {
    let org_id = active_org_id(client)?;
    client.send(
        "DELETE",
        &["v1", "orgs", &org_id, "invitations", invite_id],
        None,
    )?;
    match format {
        Format::Json => print_json(&json!({ "revoked": true, "invite_id": invite_id })),
        Format::Table => out(format!("Revoked invitation {invite_id}.")),
    }
    Ok(())
}
