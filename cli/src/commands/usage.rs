//! `spine usage`: organization token and serving usage over recent UTC days.

use serde_json::Value;

use crate::commands::api_client;
use crate::config::Settings;
use crate::error::Result;
use crate::http::ApiError;
use crate::opaque::sanitize_token_usage;
use crate::output::{
    eyebrow, format_relative_time, format_short_utc, format_tokens_compact, format_tokens_exact,
    out, print_json, room_for_people, show, Format, TableView,
};
use crate::tui::{fits, grid, Figure, Rows, Theme, Top};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TokenUsageTotals {
    pub all_time_tokens: u64,
    pub today_tokens: u64,
    pub week_tokens: u64,
    pub serving_tokens: u64,
    pub serving_today_tokens: u64,
    pub serving_week_tokens: u64,
    pub training_tokens: u64,
    pub training_today_tokens: u64,
    pub training_week_tokens: u64,
    pub serving_requests_all_time: u64,
    pub serving_requests_today: u64,
    pub serving_requests_week: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenUsageDay {
    pub date: String,
    pub total_tokens: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub serving_tokens: u64,
    pub training_tokens: u64,
    pub serving_requests: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExperienceTokenUsage {
    pub experience_id: String,
    pub experience_name: String,
    pub served: bool,
    pub updated_at: Option<String>,
    pub total_tokens: u64,
    pub serving_tokens: u64,
    pub serving_requests: u64,
    pub last_used_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TokenUsageReport {
    pub organization_id: String,
    pub window_days: u16,
    pub totals: TokenUsageTotals,
    pub daily: Vec<TokenUsageDay>,
    pub by_experience: Vec<ExperienceTokenUsage>,
}

impl TokenUsageReport {
    pub fn from_value(raw: &Value) -> Self {
        let clean = sanitize_token_usage(raw);
        let obj = clean.as_object();
        let totals_obj = obj.and_then(|o| o.get("totals")).and_then(Value::as_object);
        let u64_of = |map: Option<&serde_json::Map<String, Value>>, key: &str| -> u64 {
            map.and_then(|m| m.get(key))
                .and_then(Value::as_u64)
                .unwrap_or(0)
        };
        let totals = TokenUsageTotals {
            all_time_tokens: u64_of(totals_obj, "all_time_tokens"),
            today_tokens: u64_of(totals_obj, "today_tokens"),
            week_tokens: u64_of(totals_obj, "week_tokens"),
            serving_tokens: u64_of(totals_obj, "serving_tokens"),
            serving_today_tokens: u64_of(totals_obj, "serving_today_tokens"),
            serving_week_tokens: u64_of(totals_obj, "serving_week_tokens"),
            training_tokens: u64_of(totals_obj, "training_tokens"),
            training_today_tokens: u64_of(totals_obj, "training_today_tokens"),
            training_week_tokens: u64_of(totals_obj, "training_week_tokens"),
            serving_requests_all_time: u64_of(totals_obj, "serving_requests_all_time"),
            serving_requests_today: u64_of(totals_obj, "serving_requests_today"),
            serving_requests_week: u64_of(totals_obj, "serving_requests_week"),
        };

        let daily = obj
            .and_then(|o| o.get("daily"))
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(Value::as_object)
                    .map(|row| TokenUsageDay {
                        date: row
                            .get("date")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        total_tokens: u64_of(Some(row), "total_tokens"),
                        prompt_tokens: u64_of(Some(row), "prompt_tokens"),
                        completion_tokens: u64_of(Some(row), "completion_tokens"),
                        serving_tokens: u64_of(Some(row), "serving_tokens"),
                        training_tokens: u64_of(Some(row), "training_tokens"),
                        serving_requests: u64_of(Some(row), "serving_requests"),
                    })
                    .collect()
            })
            .unwrap_or_default();

        let by_experience = obj
            .and_then(|o| o.get("by_experience"))
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(Value::as_object)
                    .map(|row| ExperienceTokenUsage {
                        experience_id: row
                            .get("experience_id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        experience_name: row
                            .get("experience_name")
                            .and_then(Value::as_str)
                            .unwrap_or("Experience")
                            .to_string(),
                        served: row.get("served").and_then(Value::as_bool).unwrap_or(false),
                        updated_at: row
                            .get("updated_at")
                            .and_then(Value::as_str)
                            .map(String::from),
                        total_tokens: u64_of(Some(row), "total_tokens"),
                        serving_tokens: u64_of(Some(row), "serving_tokens"),
                        serving_requests: u64_of(Some(row), "serving_requests"),
                        last_used_at: row
                            .get("last_used_at")
                            .and_then(Value::as_str)
                            .map(String::from),
                    })
                    .collect()
            })
            .unwrap_or_default();

        Self {
            organization_id: obj
                .and_then(|o| o.get("organization_id"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            window_days: obj
                .and_then(|o| o.get("window_days"))
                .and_then(Value::as_u64)
                .and_then(|n| u16::try_from(n).ok())
                .unwrap_or(14),
            totals,
            daily,
            by_experience,
        }
    }
}

pub fn run(days: u16, format: Format, settings: &Settings) -> Result<()> {
    let client = api_client(settings)?;
    let days_str = days.to_string();
    let raw = match client.get_json(&["v1", "usage", "tokens"], &[("days", days_str.as_str())]) {
        Ok(value) => value,
        Err(ApiError::Status {
            status: 404 | 501, ..
        }) if format == Format::Table => {
            out("Token usage reporting is not available on this server yet.");
            return Ok(());
        }
        Err(error) => return Err(error.into()),
    };

    let clean = sanitize_token_usage(&raw);
    if format == Format::Json {
        print_json(&clean);
        return Ok(());
    }

    let report = TokenUsageReport::from_value(&clean);
    print_report(&report);
    Ok(())
}

fn bar_meter(value: u64, max: u64, width: usize, [full, empty]: [&str; 2]) -> String {
    if width == 0 {
        return String::new();
    }
    if value == 0 || max == 0 {
        return "·".repeat(width.min(4));
    }
    let ratio = (value as f64 / max as f64).clamp(0.0, 1.0);
    let filled = ((ratio * width as f64).round() as usize).clamp(1, width);
    format!("{}{}", full.repeat(filled), empty.repeat(width - filled))
}

fn format_exp_updated(raw: Option<&str>) -> String {
    match raw {
        Some(ts) if !ts.is_empty() => {
            let rel = format_relative_time(ts);
            let utc = format_short_utc(ts);
            if rel.is_empty() || rel == utc {
                utc
            } else {
                format!("{rel} ({utc})")
            }
        }
        _ => "—".to_string(),
    }
}

/// The totals as a list of names and values.
fn totals(report: &TokenUsageReport) -> TableView {
    let t = &report.totals;

    let mut summary =
        TableView::properties(format!("Token Usage (last {} days)", report.window_days));
    summary.property(
        "Today",
        format!(
            "{} tokens ({} serving · {} reqs)",
            format_tokens_exact(t.today_tokens),
            format_tokens_compact(t.serving_today_tokens),
            format_tokens_exact(t.serving_requests_today),
        ),
    );
    summary.property(
        "Last 7 days",
        format!(
            "{} tokens ({} serving · {} reqs)",
            format_tokens_exact(t.week_tokens),
            format_tokens_compact(t.serving_week_tokens),
            format_tokens_exact(t.serving_requests_week),
        ),
    );
    summary.property(
        "All time",
        format!("{} tokens", format_tokens_exact(t.all_time_tokens)),
    );
    summary.property(
        "Serving usage",
        format!(
            "{} tokens · {} requests",
            format_tokens_exact(t.serving_tokens),
            format_tokens_exact(t.serving_requests_all_time),
        ),
    );
    summary.property(
        "Learning usage",
        format!("{} tokens", format_tokens_exact(t.training_tokens)),
    );
    summary
}

/// The days and the experiences, each when there are any.
/// For a person the bars and the times shorten to what `room` leaves them.
fn breakdown(report: &TokenUsageReport, room: Option<usize>) -> Vec<TableView> {
    let people = room.is_some();
    let room = room.unwrap_or(usize::MAX);
    let mut tables = Vec::new();
    if !report.daily.is_empty() {
        let max_tokens = report
            .daily
            .iter()
            .map(|d| d.total_tokens)
            .max()
            .unwrap_or(0);
        let mut daily =
            TableView::new(&["Date", "Activity", "Total", "Serving", "Learning", "Reqs"])
                .titled("Daily Breakdown");
        for row in &report.daily {
            daily.row([
                row.date.clone(),
                bar_meter(
                    row.total_tokens,
                    max_tokens,
                    // The other columns and the frame take 54 cells.
                    room.saturating_sub(54).clamp(4, 16),
                    if people {
                        ["━", "─"]
                    } else {
                        ["█", "░"]
                    },
                ),
                format_tokens_exact(row.total_tokens),
                format_tokens_compact(row.serving_tokens),
                format_tokens_compact(row.training_tokens),
                format_tokens_exact(row.serving_requests),
            ]);
        }
        tables.push(daily);
    }

    if !report.by_experience.is_empty() {
        let mut exps = TableView::new(&[
            "Experience",
            "Status",
            "Total",
            "Serving",
            "Reqs",
            "Updated",
        ])
        .titled("By Experience");
        for row in &report.by_experience {
            exps.row([
                row.experience_name.clone(),
                match (row.served, people) {
                    (true, true) => "Live".to_string(),
                    (true, false) => "● Live".to_string(),
                    (false, _) => "Idle".to_string(),
                },
                format_tokens_exact(row.total_tokens),
                format_tokens_compact(row.serving_tokens),
                format_tokens_exact(row.serving_requests),
                {
                    let at = row.updated_at.as_deref().or(row.last_used_at.as_deref());
                    match at.map(format_relative_time) {
                        Some(ago) if room < 100 && !ago.is_empty() => ago,
                        _ => format_exp_updated(at),
                    }
                },
            ]);
        }
        tables.push(exps);
    }

    tables
}

pub fn render_report(report: &TokenUsageReport) -> String {
    let mut sections = vec![totals(report).plain()];
    sections.extend(breakdown(report, None).iter().map(TableView::plain));
    sections.join("\n\n")
}

/// The same report for a person: the totals as one grid of figures, then the days and the
/// experiences. Where the grid has no room for all of them the totals stay a list.
fn board(report: &TokenUsageReport, room: usize) -> String {
    let t = &report.totals;
    let ink = Theme::mono().ink();
    let total = |label: &str, tokens: u64| Figure::new(label, format_tokens_exact(tokens), ink);
    let requests = |serving: u64, count: u64| {
        format!(
            "{} serving, {} reqs",
            format_tokens_compact(serving),
            format_tokens_exact(count)
        )
    };
    let figures = [
        total("Today", t.today_tokens)
            .note(requests(t.serving_today_tokens, t.serving_requests_today)),
        total("Last 7 days", t.week_tokens)
            .note(requests(t.serving_week_tokens, t.serving_requests_week)),
        total("All time", t.all_time_tokens),
        total("Serving", t.serving_tokens).note(format!(
            "{} requests",
            format_tokens_exact(t.serving_requests_all_time)
        )),
        total("Learning", t.training_tokens),
    ];
    let first = if fits(&figures, room) {
        let room = room.min(112);
        let lines = grid(&figures, room, Rows::Full, Top::Closed, &Theme::mono());
        let lines: Vec<String> = lines.iter().map(ToString::to_string).collect();
        format!(
            "{}\n{}",
            eyebrow(&format!("Token usage, last {} days", report.window_days)),
            lines.join("\n")
        )
    } else {
        totals(report).card(room)
    };
    let mut sections = vec![first];
    sections.extend(
        breakdown(report, Some(room))
            .iter()
            .map(|table| table.card(room)),
    );
    sections.join("\n\n")
}

fn print_report(report: &TokenUsageReport) {
    match room_for_people() {
        Some(room) => show(&board(report, room)),
        None => out(render_report(report)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn renders_totals_daily_bars_and_experiences() {
        let payload = json!({
            "organization_id": "org-1",
            "window_days": 7,
            "totals": {
                "all_time_tokens": 1248500,
                "today_tokens": 84200,
                "week_tokens": 412900,
                "serving_tokens": 318400,
                "serving_today_tokens": 24600,
                "serving_week_tokens": 148200,
                "training_tokens": 930100,
                "training_today_tokens": 59600,
                "training_week_tokens": 264700,
                "serving_requests_all_time": 2340,
                "serving_requests_today": 142,
                "serving_requests_week": 890
            },
            "daily": [
                {
                    "date": "2026-12-17",
                    "total_tokens": 41200,
                    "prompt_tokens": 28400,
                    "completion_tokens": 12800,
                    "serving_tokens": 11500,
                    "training_tokens": 29700,
                    "serving_requests": 64
                },
                {
                    "date": "2026-12-18",
                    "total_tokens": 84200,
                    "prompt_tokens": 52000,
                    "completion_tokens": 32200,
                    "serving_tokens": 24600,
                    "training_tokens": 59600,
                    "serving_requests": 142
                }
            ],
            "by_experience": [
                {
                    "experience_id": "exp-1",
                    "experience_name": "TEKNOFEST AKS Circuit Optimizer",
                    "served": true,
                    "updated_at": "2026-12-18T20:16:21Z",
                    "total_tokens": 182400,
                    "serving_tokens": 64200,
                    "serving_requests": 412,
                    "last_used_at": "2026-12-18T20:16:21Z"
                }
            ]
        });

        let report = TokenUsageReport::from_value(&payload);
        assert_eq!(
            report.by_experience[0].experience_name,
            "TEKNOFEST AKS Circuit Optimizer"
        );
        let rendered = render_report(&report);
        for want in [
            "Token Usage (last 7 days)",
            "84,200 tokens",
            "412,900 tokens",
            "1,248,500 tokens",
            "318,400 tokens · 2,340 requests",
            "Daily Breakdown",
            "2026-12-18",
            "████████████████",
            "By Experience",
            "TEKNOFEST AKS Circuit",
            "Optimizer",
            "● Live",
        ] {
            assert!(rendered.contains(want), "missing {want:?}:\n{rendered}");
        }

        // For a person the totals are one grid, or a list where it has no room.
        let wide = board(&report, 110);
        for want in [
            "TOKEN USAGE, LAST 7 DAYS",
            "LAST 7 DAYS",
            "1,248,500",
            "24.6k serving, 142 reqs",
            "2,340 requests",
            "━━━━━━━━━━━━━━━━",
            "▪ Live",
        ] {
            assert!(wide.contains(want), "missing {want:?}:\n{wide}");
        }
        // At 64 a day still has its bar on one line.
        let middle = board(&report, 64);
        let days = middle.lines().filter(|line| line.contains("2026-")).count();
        let bars = middle.lines().filter(|line| line.contains('━')).count();
        assert_eq!(days, bars, "{middle}");
        let narrow = board(&report, 48);
        for want in ["TODAY", "84,200 tokens", "1,248,500", "930,100"] {
            assert!(narrow.contains(want), "missing {want:?}:\n{narrow}");
        }
        assert!(
            narrow.lines().all(|line| line.chars().count() <= 48),
            "{narrow}"
        );
    }
}
