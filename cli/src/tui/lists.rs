//! The lists of projects and experiences, drawn by the interface itself
//! from what `spine … list -f json` prints: the same request and the same fields as the plain
//! command, with coloured status indicators in place of a boxed table.

use serde_json::Value;
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};

use crate::opaque::stage_label as exp_stage_label;
use crate::output::cell;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Projects,
    Experiences,
}

/// How a cell is coloured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Plain,
    /// An identifier: quieter than the name beside it.
    Quiet,
    Good,
    Bad,
    Warn,
    /// Under way.
    Busy,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Text(String, Tone),
    /// A dot in the tone's colour, then the words.
    Status(String, Tone),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub title: String,
    pub columns: Vec<&'static str>,
    pub rows: Vec<Vec<Cell>>,
}

/// Which list a command is, when the interface draws it itself. A command that already
/// asks for a format keeps the plain output.
pub fn kind_of(words: &[String]) -> Option<Kind> {
    if words
        .iter()
        .any(|w| w == "-f" || w.starts_with("--format") || w.starts_with("-f"))
    {
        return None;
    }
    match words
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["project", "list"] | ["project", "list", "--include-archived"] => Some(Kind::Projects),
        ["experience" | "exp", "list"]
        | ["experience" | "exp", "list", "--include-archived"]
        | ["experience" | "exp", "list", "--project", _]
        | ["experience" | "exp", "list", "--project", _, "--include-archived"]
        | ["experience" | "exp", "list", "--include-archived", "--project", _] => {
            Some(Kind::Experiences)
        }
        _ => None,
    }
}

/// `12 Dec 09:00`, in UTC; anything else as it came.
fn short_time(raw: &str) -> String {
    match OffsetDateTime::parse(raw, &Rfc3339) {
        Ok(at) => {
            let at = at.to_offset(UtcOffset::UTC);
            let month = at.month().to_string();
            format!(
                "{} {} {:02}:{:02}",
                at.day(),
                &month[..3],
                at.hour(),
                at.minute()
            )
        }
        Err(_) => raw.to_string(),
    }
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn rows<'a>(json: &'a Value, key: &str) -> Option<&'a Vec<Value>> {
    json.get(key).and_then(Value::as_array)
}

pub fn table(kind: Kind, json: &Value) -> Option<Table> {
    match kind {
        Kind::Projects => {
            let projects = rows(json, "projects")?;
            Some(Table {
                title: match projects.len() {
                    0 => "No projects yet. Create one with spine project create --name \"...\" --summary \"...\"".into(),
                    n => plural(n, "project", "projects"),
                },
                columns: vec!["Project", "Name", "Experiences", "Updated"],
                rows: projects
                    .iter()
                    .map(|project| {
                        let count = project
                            .get("experience_count")
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        let updated =
                            cell(project.get("updated_at").or(project.get("created_at")), "");
                        vec![
                            Cell::Text(
                                cell(project.get("project_id").or_else(|| project.get("id")), ""),
                                Tone::Quiet,
                            ),
                            Cell::Text(cell(project.get("name"), ""), Tone::Plain),
                            Cell::Text(
                                plural(count as usize, "experience", "experiences"),
                                if count == 0 { Tone::Quiet } else { Tone::Plain },
                            ),
                            Cell::Text(short_time(&updated), Tone::Quiet),
                        ]
                    })
                    .collect(),
            })
        }
        Kind::Experiences => {
            let experiences = rows(json, "experiences")?;
            Some(Table {
                title: match experiences.len() {
                    0 => "No experiences yet. Create one with spine experience create --project <id> --brief \"...\"".into(),
                    n => plural(n, "experience", "experiences"),
                },
                columns: vec!["Experience", "Name", "Code name", "Stage", "Serving", "Updated"],
                rows: experiences
                    .iter()
                    .map(|exp| {
                        let stage = cell(exp.get("stage"), "setting_up");
                        let tone = match stage.as_str() {
                            "ready" => Tone::Good,
                            "needs_input" => Tone::Warn,
                            "error" => Tone::Bad,
                            "paused" | "archived" => Tone::Quiet,
                            _ => Tone::Busy,
                        };
                        let live = exp
                            .get("served")
                            .and_then(Value::as_bool)
                            .or_else(|| exp.pointer("/serving/live").and_then(Value::as_bool))
                            .unwrap_or(false);
                        let served = if live {
                            Cell::Status("Live".into(), Tone::Good)
                        } else {
                            Cell::Text("Off".into(), Tone::Quiet)
                        };
                        let updated = cell(exp.get("updated_at").or(exp.get("created_at")), "");
                        vec![
                            Cell::Text(
                                cell(exp.get("experience_id").or_else(|| exp.get("id")), ""),
                                Tone::Quiet,
                            ),
                            Cell::Text(cell(exp.get("name"), ""), Tone::Plain),
                            Cell::Text(cell(exp.get("code_name"), "-"), Tone::Quiet),
                            Cell::Status(exp_stage_label(&stage).to_string(), tone),
                            served,
                            Cell::Text(short_time(&updated), Tone::Quiet),
                        ]
                    })
                    .collect(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn only_plain_list_commands_are_drawn_natively() {
        assert_eq!(kind_of(&words("project list")), Some(Kind::Projects));
        assert_eq!(kind_of(&words("experience list")), Some(Kind::Experiences));
        assert_eq!(
            kind_of(&words("exp list --project p-1")),
            Some(Kind::Experiences)
        );
        assert_eq!(kind_of(&words("task list")), None);
        assert_eq!(kind_of(&words("run list")), None);
        assert_eq!(kind_of(&words("model list")), None);
        assert_eq!(kind_of(&words("project list -f json")), None);
        assert_eq!(kind_of(&words("experience status e-1")), None);
    }

    #[test]
    fn projects_and_experiences_render_opaque_stage_and_serving() {
        let projects = table(
            Kind::Projects,
            &json!({"projects": [{"project_id": "p-1", "slug": "logistics", "name": "Logistics", "experience_count": 2, "updated_at": "2026-12-18T09:05:00Z"}]}),
        )
        .unwrap();
        assert_eq!(projects.title, "1 project");
        assert_eq!(
            projects.rows[0][2],
            Cell::Text("2 experiences".into(), Tone::Plain)
        );

        let exps = table(
            Kind::Experiences,
            &json!({"experiences": [
                {"experience_id": "e-1", "name": "Routing", "code_name": "M-v13-moonwalk-exp-midi-tr-3fa9c2", "stage": "ready", "served": true, "updated_at": "2026-12-18T09:05:00Z"},
                {"experience_id": "e-2", "name": "Pricing", "stage": "needs_input", "served": false, "updated_at": "2026-12-18T09:05:00Z"}
            ]}),
        )
        .unwrap();
        assert_eq!(exps.title, "2 experiences");
        assert_eq!(
            exps.rows[0][2],
            Cell::Text("M-v13-moonwalk-exp-midi-tr-3fa9c2".into(), Tone::Quiet)
        );
        assert_eq!(exps.rows[1][2], Cell::Text("-".into(), Tone::Quiet));
        assert_eq!(exps.rows[0][3], Cell::Status("Ready".into(), Tone::Good));
        assert_eq!(exps.rows[0][4], Cell::Status("Live".into(), Tone::Good));
        assert_eq!(
            exps.rows[1][3],
            Cell::Status("Needs input".into(), Tone::Warn)
        );
        assert_eq!(exps.rows[1][4], Cell::Text("Off".into(), Tone::Quiet));
    }
}
