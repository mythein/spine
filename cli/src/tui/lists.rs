//! The lists of tasks, runs and models, drawn by the interface itself from what
//! `spine … list -f json` prints: the same request and the same fields as the plain
//! command, with a coloured status and a progress bar in place of a boxed table.

use serde_json::Value;
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};

use crate::commands::model::{duration, serving};
use crate::commands::run::{percent, stage_label, status_label};
use crate::commands::task::size_of;
use crate::output::cell;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Tasks,
    Worlds,
    Runs,
    Models,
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
    /// A bar filled to the percent, in the tone's colour.
    Bar(u64, Tone),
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
        ["task", "list"] => Some(Kind::Tasks),
        ["task", "worlds"] => Some(Kind::Worlds),
        ["run", "list"] | ["run", "list", "--task", _] => Some(Kind::Runs),
        ["model", "list"] | ["model", "list", "--served"] => Some(Kind::Models),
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
        Kind::Tasks => {
            let tasks = rows(json, "tasks")?;
            Some(Table {
                title: match tasks.len() {
                    0 => "No tasks yet. Create one in the console, or with spine task create --prompt \"...\"".into(),
                    n => plural(n, "task", "tasks"),
                },
                columns: vec!["Task", "Name", "Files", "Updated"],
                rows: tasks
                    .iter()
                    .map(|task| {
                        let count = task.get("file_count").and_then(Value::as_u64).unwrap_or(0);
                        let files = match count {
                            0 => "none".to_string(),
                            n => format!("{} · {}", plural(n as usize, "file", "files"), size_of(task.get("total_bytes"))),
                        };
                        let updated = cell(task.get("updated_at").or(task.get("created_at")), "");
                        vec![
                            Cell::Text(cell(task.get("id"), ""), Tone::Quiet),
                            Cell::Text(cell(task.get("name"), ""), Tone::Plain),
                            Cell::Text(files, if count == 0 { Tone::Quiet } else { Tone::Plain }),
                            Cell::Text(short_time(&updated), Tone::Quiet),
                        ]
                    })
                    .collect(),
            })
        }
        Kind::Worlds => {
            let worlds = rows(json, "worlds")?;
            Some(Table {
                title: match worlds.len() {
                    0 => "No catalog worlds listed for this account.".into(),
                    n => plural(n, "world", "worlds"),
                },
                columns: vec!["World", "Name", "Description"],
                rows: worlds
                    .iter()
                    .map(|world| {
                        vec![
                            Cell::Text(cell(world.get("id"), ""), Tone::Quiet),
                            Cell::Text(cell(world.get("name"), ""), Tone::Plain),
                            Cell::Text(cell(world.get("description"), ""), Tone::Plain),
                        ]
                    })
                    .collect(),
            })
        }
        Kind::Runs => {
            let runs = rows(json, "runs")?;
            let open = json
                .get("training_open")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Some(Table {
                title: match (runs.len(), open) {
                    (0, true) => {
                        "No runs yet. Start one with spine run start TASK_ID --max-gpu-hours N"
                            .into()
                    }
                    (0, false) => "No runs yet. Training is coming soon.".into(),
                    (n, _) => plural(n, "run", "runs"),
                },
                columns: vec!["Run", "Task", "Status", "Progress", "Started"],
                rows: runs
                    .iter()
                    .map(|run| {
                        let status = cell(run.get("status"), "");
                        let tone = match status.as_str() {
                            "succeeded" => Tone::Good,
                            "failed" => Tone::Bad,
                            "cancelled" => Tone::Warn,
                            _ => Tone::Busy,
                        };
                        let label = if status == "running" {
                            stage_label(&cell(run.get("stage"), "")).to_string()
                        } else {
                            status_label(&status).to_string()
                        };
                        vec![
                            Cell::Text(cell(run.get("id"), ""), Tone::Quiet),
                            Cell::Text(cell(run.get("task_name"), ""), Tone::Plain),
                            Cell::Status(label, tone),
                            Cell::Bar(percent(run), tone),
                            Cell::Text(short_time(&cell(run.get("created_at"), "")), Tone::Quiet),
                        ]
                    })
                    .collect(),
            })
        }
        Kind::Models => {
            let models = rows(json, "models")?;
            Some(Table {
                title: match models.len() {
                    0 => "No models yet. A run that finishes leaves one.".into(),
                    n => plural(n, "model", "models"),
                },
                columns: vec!["Model", "Name", "Result", "Trained in", "Serving"],
                rows: models
                    .iter()
                    .map(|model| {
                        let result = match cell(model.pointer("/evaluation/verdict"), "").as_str() {
                            "better" => Cell::Status("Better".into(), Tone::Good),
                            "not_better" => Cell::Status("Not better".into(), Tone::Warn),
                            "inconclusive" => Cell::Status("Inconclusive".into(), Tone::Quiet),
                            other => Cell::Text(other.to_string(), Tone::Quiet),
                        };
                        let trained = model
                            .pointer("/training/seconds")
                            .and_then(Value::as_f64)
                            .map(duration)
                            .unwrap_or_default();
                        let served = match serving(model).as_str() {
                            "on" => Cell::Status("Serving".into(), Tone::Good),
                            "starting" => Cell::Status("Starting".into(), Tone::Busy),
                            "stopping" => Cell::Status("Stopping".into(), Tone::Busy),
                            _ => Cell::Text("Off".into(), Tone::Quiet),
                        };
                        vec![
                            Cell::Text(cell(model.get("id"), ""), Tone::Quiet),
                            Cell::Text(cell(model.get("name"), ""), Tone::Plain),
                            result,
                            Cell::Text(trained, Tone::Plain),
                            served,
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
        assert_eq!(kind_of(&words("task list")), Some(Kind::Tasks));
        assert_eq!(kind_of(&words("task worlds")), Some(Kind::Worlds));
        assert_eq!(kind_of(&words("run list --task t-1")), Some(Kind::Runs));
        assert_eq!(kind_of(&words("model list --served")), Some(Kind::Models));
        assert_eq!(kind_of(&words("task list -f json")), None);
        assert_eq!(kind_of(&words("task info t-1")), None);
    }

    #[test]
    fn runs_carry_their_state_in_colour_and_a_bar() {
        let json = json!({"training_open": true, "runs": [
            {"id": "run-2", "task_name": "Routing", "status": "running", "stage": "training", "progress": 41, "created_at": "2026-12-12T09:05:00Z"},
            {"id": "run-1", "task_name": "Stock", "status": "failed", "progress": 34, "created_at": "bad"},
        ]});
        let table = table(Kind::Runs, &json).unwrap();
        assert_eq!(table.title, "2 runs");
        assert_eq!(
            table.rows[0][2],
            Cell::Status("Training".into(), Tone::Busy)
        );
        assert_eq!(table.rows[0][3], Cell::Bar(41, Tone::Busy));
        assert_eq!(
            table.rows[0][4],
            Cell::Text("12 Dec 09:05".into(), Tone::Quiet)
        );
        assert_eq!(table.rows[1][2], Cell::Status("Failed".into(), Tone::Bad));
        assert_eq!(table.rows[1][4], Cell::Text("bad".into(), Tone::Quiet));
        let empty = table_of(json!({"training_open": false, "runs": []}));
        assert_eq!(empty.title, "No runs yet. Training is coming soon.");
    }

    fn table_of(json: Value) -> Table {
        table(Kind::Runs, &json).unwrap()
    }

    #[test]
    fn tasks_and_models_read_as_the_console_does() {
        let tasks = table(Kind::Tasks, &json!({"tasks": [{"id": "t-1", "name": "Stock", "file_count": 3, "total_bytes": 2048}]})).unwrap();
        assert_eq!(tasks.title, "1 task");
        assert_eq!(
            tasks.rows[0][2],
            Cell::Text("3 files · 2.0 KiB".into(), Tone::Plain)
        );
        let models = table(
            Kind::Models,
            &json!({"models": [{"id": "m-1", "name": "Stock", "evaluation": {"verdict": "better"},
            "training": {"seconds": 3725.0}, "serving": {"status": "on"}}]}),
        )
        .unwrap();
        assert_eq!(models.rows[0][2], Cell::Status("Better".into(), Tone::Good));
        assert_eq!(
            models.rows[0][4],
            Cell::Status("Serving".into(), Tone::Good)
        );
        assert!(table(Kind::Models, &json!({"nothing": 1})).is_none());
        let worlds = table(
            Kind::Worlds,
            &json!({"worlds": [{"id": "peak-store-r1", "name": "Peak Store", "description": "Dispatch grid storage."}]}),
        )
        .unwrap();
        assert_eq!(worlds.title, "1 world");
        assert_eq!(
            worlds.rows[0][0],
            Cell::Text("peak-store-r1".into(), Tone::Quiet)
        );
        let no_worlds = table(Kind::Worlds, &json!({"worlds": []})).unwrap();
        assert_eq!(
            no_worlds.title,
            "No catalog worlds listed for this account."
        );
    }
}
