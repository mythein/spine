//! Printing: tables for people, JSON and CSV for programs.

use std::io::{self, ErrorKind, IsTerminal, Write};

use clap::ValueEnum;
use comfy_table::{
    presets::UTF8_FULL_CONDENSED, ContentArrangement, ContentLineStyle, LineStyle, Table,
    TableStyle,
};
use serde_json::{Map, Value};
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};
use unicode_width::UnicodeWidthStr;

use crate::error::{CliError, Result};
use crate::tui::{ansi, dress, state_sign, Theme};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    Table,
    Json,
}

/// Write a line to standard output. A closed pipe (`spine ... | head`) ends
/// the program quietly instead of with a panic.
pub fn out(text: impl AsRef<str>) {
    let mut stdout = io::stdout().lock();
    if let Err(error) = writeln!(stdout, "{}", text.as_ref()) {
        if error.kind() == ErrorKind::BrokenPipe {
            std::process::exit(0);
        }
    }
}

/// Write a line to standard error (progress, prompts, notes).
pub fn note(text: impl AsRef<str>) {
    let _ = writeln!(io::stderr().lock(), "{}", text.as_ref());
}

pub fn print_json(value: &Value) {
    out(serde_json::to_string_pretty(value).expect("a JSON value always serializes"));
}

/// A titled table. With no rows only the title is printed.
pub struct TableView {
    pub title: Option<String>,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    /// Names and values of one thing, which need no headings.
    facts: bool,
}

impl TableView {
    pub fn new(columns: &[&str]) -> Self {
        Self {
            title: None,
            columns: columns.iter().map(|c| c.to_string()).collect(),
            rows: Vec::new(),
            facts: false,
        }
    }

    pub fn properties(title: impl Into<String>) -> Self {
        let mut view = Self::new(&["Property", "Value"]);
        view.title = Some(title.into());
        view.facts = true;
        view
    }

    pub fn titled(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn row<I, S>(&mut self, cells: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.rows.push(cells.into_iter().map(Into::into).collect());
    }

    pub fn property(&mut self, name: &str, value: impl Into<String>) {
        self.row([name.to_string(), value.into()]);
    }

    /// The card for a person at a terminal, and the plain table for everything else.
    pub fn render(&self) -> String {
        match room_for_people() {
            Some(room) => self.card(room),
            None => self.plain(),
        }
    }

    /// What a file or another program gets. Its shape is kept from release to release.
    pub fn plain(&self) -> String {
        let mut text = self.title.clone().unwrap_or_default();
        if self.rows.is_empty() || self.columns.is_empty() {
            return text;
        }
        let mut table = Table::new();
        table.load_style(UTF8_FULL_CONDENSED);
        table.set_header(self.columns.clone());
        for row in &self.rows {
            table.add_row(row.clone());
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&table.to_string());
        text
    }

    /// A card with its title in the frame, as the panels of the full-screen interface:
    /// capital labels, one line under the headings, a sign before each state.
    pub fn card(&self, room: usize) -> String {
        let title = self.title.clone().unwrap_or_default();
        if self.rows.is_empty() || self.columns.is_empty() {
            return title;
        }
        let mut table = Table::new();
        table.load_style(CARD);
        table.set_content_arrangement(ContentArrangement::Dynamic);
        table.set_width(u16::try_from(room).unwrap_or(u16::MAX));
        if !self.facts {
            table.set_header(self.columns.iter().map(|c| c.to_uppercase()));
        }
        for row in &self.rows {
            let name = row.first().map(String::as_str).unwrap_or_default();
            table.add_row(row.iter().enumerate().map(|(at, value)| {
                if self.facts && at == 0 {
                    return value.to_uppercase();
                }
                let about = if self.facts {
                    name
                } else {
                    self.columns.get(at).map(String::as_str).unwrap_or_default()
                };
                with_sign(about, value)
            }));
        }
        let text = table.to_string().replace(HOLD, " ");
        if title.is_empty() {
            return text;
        }
        let label = format!("[ {title} ]");
        let (top, rest) = text.split_once('\n').unwrap_or((text.as_str(), ""));
        match UnicodeWidthStr::width(top).checked_sub(UnicodeWidthStr::width(label.as_str()) + 5) {
            Some(left) if left > 0 => format!("┌─ {label} {}┐\n{rest}", "─".repeat(left)),
            _ => format!("{label}\n{text}"),
        }
    }

    pub fn print(&self) {
        show(&self.render());
    }
}

/// The frame of a card: lines around it and under the headings, none between the columns.
const CARD: TableStyle = TableStyle::new()
    .top_border(LineStyle::new('┌', '─', '─', '┐'))
    .header_lines(ContentLineStyle::none().left('│').right('│'))
    .header_separator(LineStyle::new('├', '─', '─', '┤'))
    .content_lines(ContentLineStyle::none().left('│').right('│'))
    .bottom_border(LineStyle::new('└', '─', '─', '┘'));

/// Holds a sign to its word while the table breaks lines; a space once it is printed.
const HOLD: char = '\u{a0}';

/// A state with the sign the full-screen interface shows for it.
fn with_sign(about: &str, value: &str) -> String {
    let word = value.split(" (").next().unwrap_or_default();
    let sign = match about {
        "Stage" | "Live" | "Serving" | "Status" => state_sign(word),
        _ => None,
    };
    let Some(sign) = sign else {
        return value.to_string();
    };
    format!("{sign}{HOLD}{value}")
}

/// How wide a card may be when a person reads the output: at a terminal its own width, and in
/// the full-screen interface, which runs commands with their output piped, the width of its
/// transcript. `None` when the output goes to a file or another program.
pub fn room_for_people() -> Option<usize> {
    let told = std::env::var("SPINE_TABLE_WIDTH")
        .ok()
        .and_then(|w| w.trim().parse::<usize>().ok())
        .filter(|w| *w >= 20);
    told.or_else(|| {
        io::stdout().is_terminal().then(|| {
            ratatui::crossterm::terminal::size().map_or(80, |(columns, _)| usize::from(columns))
        })
    })
}

/// Colour codes only at a terminal that shows them, and never under `NO_COLOR`.
fn in_colour() -> bool {
    let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    io::stdout().is_terminal()
        && !set("NO_COLOR")
        && std::env::var("TERM").map_or(true, |term| term != "dumb")
        && (!cfg!(windows) || set("WT_SESSION") || set("TERM"))
}

/// Print what a person reads, in colour where the terminal has it.
pub fn show(text: &str) {
    if in_colour() {
        let theme = Theme::printed();
        for line in text.split('\n') {
            out(ansi(&dress(line, &theme)));
        }
    } else {
        out(text);
    }
}

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64 / 1024.0;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    format!("{size:.1} {}", UNITS[unit])
}

pub fn yes_no(value: bool) -> &'static str {
    if value {
        "yes"
    } else {
        "no"
    }
}

/// Editorial bracketed uppercase eyebrow: `[ LABEL ]`.
pub fn eyebrow(label: &str) -> String {
    format!("[ {} ]", label.to_ascii_uppercase())
}

/// Editorial bracketed status chip with square signal dot: `[ ▪ LIVE ]`.
pub fn status_chip(glyph: &str, label: &str) -> String {
    format!("[ {glyph} {} ]", label.to_ascii_uppercase())
}

/// An RFC 3339 timestamp as `2026-12-10 13:00:00 UTC`; anything else is
/// shown as it came.
pub fn format_time(raw: &str) -> String {
    match OffsetDateTime::parse(raw, &Rfc3339) {
        Ok(parsed) => {
            let utc = parsed.to_offset(UtcOffset::UTC);
            format!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
                utc.year(),
                u8::from(utc.month()),
                utc.day(),
                utc.hour(),
                utc.minute(),
                utc.second()
            )
        }
        Err(_) => raw.to_string(),
    }
}

/// An RFC 3339 timestamp as compact UTC `18 Dec 20:16`; anything else is returned as-is.
pub fn format_short_utc(raw: &str) -> String {
    match OffsetDateTime::parse(raw, &Rfc3339) {
        Ok(parsed) => {
            let utc = parsed.to_offset(UtcOffset::UTC);
            let month = utc.month().to_string();
            format!(
                "{} {} {:02}:{:02}",
                utc.day(),
                &month[..3],
                utc.hour(),
                utc.minute()
            )
        }
        Err(_) => raw.to_string(),
    }
}

/// Relative time (`just now`, `12m ago`, `3h ago`, `2d ago`), falling back to `18 Dec 20:16`
/// when older than 30 days or unparseable.
pub fn format_relative_time(raw: &str) -> String {
    format_relative_time_from(raw, OffsetDateTime::now_utc())
}

pub fn format_relative_time_from(raw: &str, now: OffsetDateTime) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Ok(parsed) = OffsetDateTime::parse(trimmed, &Rfc3339) else {
        return trimmed.to_string();
    };
    let secs = (now - parsed).whole_seconds();
    if secs < 0 {
        return format_short_utc(trimmed);
    }
    if secs < 60 {
        "just now".to_string()
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3600)
    } else if secs < 30 * 86_400 {
        format!("{}d ago", secs / 86_400)
    } else {
        format_short_utc(trimmed)
    }
}

/// Exact integer with thousands separators: `1,248,500`.
pub fn format_tokens_exact(value: u64) -> String {
    let digits = value.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Compact token count: `940`, `84.2k`, `1.25M`, `2.10B`.
pub fn format_tokens_compact(value: u64) -> String {
    if value >= 1_000_000_000 {
        format!("{:.2}B", value as f64 / 1_000_000_000.0)
    } else if value >= 1_000_000 {
        format!("{:.2}M", value as f64 / 1_000_000.0)
    } else if value >= 10_000 {
        format!("{:.1}k", value as f64 / 1_000.0)
    } else if value >= 1_000 {
        format!("{:.2}k", value as f64 / 1_000.0)
    } else {
        value.to_string()
    }
}

/// Micro-units (millionths) as a decimal number with at least two decimals:
/// `1250000` is `1.25`, `1234567` is `1.234567`.
pub fn format_micros(micros: i128) -> String {
    let sign = if micros < 0 { "-" } else { "" };
    let absolute = micros.unsigned_abs();
    let whole = absolute / 1_000_000;
    let fraction = format!("{:06}", absolute % 1_000_000);
    let trimmed = fraction.trim_end_matches('0');
    let fraction = if trimmed.len() < 2 {
        &fraction[..2]
    } else {
        trimmed
    };
    format!("{sign}{whole}.{fraction}")
}

/// A JSON value as a table or CSV cell: text without quotes, `null` as the
/// given placeholder.
pub fn cell(value: Option<&Value>, null: &str) -> String {
    match value {
        None | Some(Value::Null) => null.to_string(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    }
}

/// The union of the rows' keys: the first row's order, then keys that only
/// later rows carry.
pub fn columns_of(rows: &[Map<String, Value>]) -> Vec<String> {
    let mut columns: Vec<String> = Vec::new();
    for row in rows {
        for key in row.keys() {
            if !columns.iter().any(|column| column == key) {
                columns.push(key.clone());
            }
        }
    }
    columns
}

/// Rows as CSV text: a header line, then one line per row; `null` and
/// missing values are empty cells.
pub fn to_csv(rows: &[Map<String, Value>]) -> String {
    let columns = columns_of(rows);
    let mut text = String::new();
    if columns.is_empty() {
        return text;
    }
    let header: Vec<String> = columns.iter().map(|c| csv_field(c)).collect();
    text.push_str(&header.join(","));
    text.push('\n');
    for row in rows {
        let line: Vec<String> = columns
            .iter()
            .map(|column| csv_field(&cell(row.get(column), "")))
            .collect();
        text.push_str(&line.join(","));
        text.push('\n');
    }
    text
}

fn csv_field(value: &str) -> String {
    let needs_quotes =
        value.contains([',', '"', '\n', '\r']) || value.starts_with(' ') || value.ends_with(' ');
    if needs_quotes {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

/// Write CSV rows to a file, or to standard output for `-`.
pub fn write_csv(rows: &[Map<String, Value>], path: &str) -> Result<()> {
    let text = to_csv(rows);
    if path == "-" {
        let mut stdout = io::stdout().lock();
        if let Err(error) = stdout.write_all(text.as_bytes()) {
            if error.kind() == ErrorKind::BrokenPipe {
                std::process::exit(0);
            }
        }
        return Ok(());
    }
    std::fs::write(path, text).map_err(|e| {
        CliError::with_details("Could not write the CSV file", format!("{path}: {e}"))
    })?;
    note(format!("Wrote {} row(s) to {path}", rows.len()));
    Ok(())
}

/// The objects of a JSON array, for generic row rendering.
pub fn object_rows(value: Option<&Value>, what: &str) -> Result<Vec<Map<String, Value>>> {
    let unexpected = |reason: &str| {
        CliError::with_details(
            "The server returned an unexpected response",
            format!("{what}: {reason}"),
        )
    };
    let items = value
        .and_then(Value::as_array)
        .ok_or_else(|| unexpected("expected a list"))?;
    items
        .iter()
        .map(|item| {
            item.as_object()
                .cloned()
                .ok_or_else(|| unexpected("expected a list of objects"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rows(value: Value) -> Vec<Map<String, Value>> {
        object_rows(Some(&value), "test").unwrap()
    }

    #[test]
    fn sizes_use_binary_units() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1024), "1.0 KiB");
        assert_eq!(format_size(1536), "1.5 KiB");
        assert_eq!(format_size(5 * 1024 * 1024 * 1024), "5.0 GiB");
        assert_eq!(format_size(u64::MAX), "16.0 EiB");
    }

    #[test]
    fn times_are_shown_in_utc() {
        assert_eq!(
            format_time("2026-12-10T13:00:00Z"),
            "2026-12-10 13:00:00 UTC"
        );
        assert_eq!(
            format_time("2026-12-10T15:30:05+03:00"),
            "2026-12-10 12:30:05 UTC"
        );
        assert_eq!(format_time("yesterday"), "yesterday");
    }

    #[test]
    fn micros_keep_exact_decimals() {
        assert_eq!(format_micros(0), "0.00");
        assert_eq!(format_micros(1_250_000), "1.25");
        assert_eq!(format_micros(1_200_000), "1.20");
        assert_eq!(format_micros(1_234_567), "1.234567");
        assert_eq!(format_micros(-500_000), "-0.50");
        assert_eq!(format_micros(3), "0.000003");
    }

    #[test]
    fn csv_has_the_union_of_columns_and_blank_nulls() {
        let csv = to_csv(&rows(json!([
            {"hour": "h1", "gpu_type": "a", "base_model": null},
            {"hour": "h2", "gpu_type": "b", "base_model": "m", "extra": 3}
        ])));
        assert_eq!(csv, "hour,gpu_type,base_model,extra\nh1,a,,\nh2,b,m,3\n");
    }

    #[test]
    fn csv_quotes_only_where_needed() {
        let csv = to_csv(&rows(
            json!([{"a": "x,y", "b": "say \"hi\"", "c": "line\nbreak", "d": "plain"}]),
        ));
        assert_eq!(
            csv,
            "a,b,c,d\n\"x,y\",\"say \"\"hi\"\"\",\"line\nbreak\",plain\n"
        );
    }

    #[test]
    fn csv_of_no_rows_is_empty() {
        assert_eq!(to_csv(&[]), "");
    }

    #[test]
    fn a_table_without_rows_is_only_its_title() {
        let view = TableView::new(&["A", "B"]).titled("Nothing here");
        assert_eq!(view.plain(), "Nothing here");
    }

    #[test]
    fn a_table_lists_every_cell() {
        let mut view = TableView::properties("Thing");
        view.property("Name", "value-1");
        let text = view.plain();
        assert!(text.starts_with("Thing\n"));
        for expected in ["Property", "Value", "Name", "value-1"] {
            assert!(text.contains(expected), "{text}");
        }
    }

    #[test]
    fn a_card_has_its_title_in_the_frame_and_lines_of_one_width() {
        let mut view = TableView::new(&["Slug", "Stage", "Live"]).titled("2 experience(s)");
        view.row(["order-dispatch", "Training", "No"]);
        view.row(["returns", "Ready", "Yes"]);
        for room in [32, 60, 120] {
            let card = view.card(room);
            let lines: Vec<&str> = card.lines().collect();
            assert!(lines[0].starts_with("┌─ [ 2 experience(s) ] ─"), "{card}");
            assert!(lines[1].contains("SLUG") && lines[1].contains("STAGE"));
            // At 32 the column is narrower than the word itself.
            assert!(card.contains('◈') && card.contains('▪'), "{card}");
            if room >= 60 {
                assert!(card.contains("◈ Training") && card.contains("▪ Yes"));
            }
            let wide = UnicodeWidthStr::width(lines[0]);
            assert!(wide <= room, "{room}:\n{card}");
            assert!(
                lines.iter().all(|l| UnicodeWidthStr::width(*l) == wide),
                "{card}"
            );
        }
    }

    #[test]
    fn a_card_of_facts_has_no_headings_and_keeps_every_value_as_it_is() {
        let mut view = TableView::properties("Experience a-very-long-identifier-0000");
        view.property("Name", "Order dispatch");
        view.property("Serving", "Live (ask)");
        let card = view.card(80);
        assert!(
            card.starts_with("[ Experience a-very-long-identifier-0000 ]\n┌"),
            "{card}"
        );
        assert!(!card.contains("PROPERTY"), "{card}");
        for kept in ["NAME", "Order dispatch", "▪ Live (ask)"] {
            assert!(card.contains(kept), "{card}");
        }
        assert_eq!(
            TableView::new(&["A"]).titled("Nothing here").card(80),
            "Nothing here"
        );
    }

    #[test]
    fn object_rows_rejects_other_shapes() {
        assert!(object_rows(Some(&json!({"a": 1})), "x").is_err());
        assert!(object_rows(Some(&json!([1, 2])), "x").is_err());
        assert!(object_rows(None, "x").is_err());
    }
}
