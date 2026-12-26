//! Timestamps the user types: RFC 3339, or a plain date meaning midnight UTC.

use time::format_description::well_known::Rfc3339;
use time::{Date, Duration, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

use crate::error::{CliError, Result};

pub const MAX_USAGE_WINDOW_DAYS: i64 = 14;

/// Parse `2026-12-01`, `2026-12-01T08:00:00` (taken as UTC) or a full
/// RFC 3339 timestamp such as `2026-12-01T08:00:00Z`. The result is in UTC.
pub fn parse_instant(raw: &str) -> std::result::Result<OffsetDateTime, String> {
    let value = raw.trim();
    if let Ok(parsed) = OffsetDateTime::parse(value, &Rfc3339) {
        return Ok(parsed.to_offset(UtcOffset::UTC));
    }
    if let Some(date) = parse_date(value) {
        return Ok(PrimitiveDateTime::new(date, Time::MIDNIGHT).assume_utc());
    }
    // A timestamp without an offset is read as UTC.
    if value.len() == 19 {
        if let Ok(parsed) = OffsetDateTime::parse(&format!("{value}Z"), &Rfc3339) {
            return Ok(parsed);
        }
    }
    Err(format!(
        "'{raw}' is not a timestamp. Use RFC 3339, for example 2026-12-01T00:00:00Z, or a date such as 2026-12-01."
    ))
}

fn parse_date(value: &str) -> Option<Date> {
    let mut parts = value.split('-');
    let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || year.len() != 4 || month.len() != 2 || day.len() != 2 {
        return None;
    }
    let month = Month::try_from(month.parse::<u8>().ok()?).ok()?;
    Date::from_calendar_date(year.parse().ok()?, month, day.parse().ok()?).ok()
}

/// `2026-12-01T00:00:00Z`: the form the API takes for hour boundaries.
pub fn to_rfc3339_seconds(instant: OffsetDateTime) -> String {
    let utc = instant.to_offset(UtcOffset::UTC);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        utc.year(),
        u8::from(utc.month()),
        utc.day(),
        utc.hour(),
        utc.minute(),
        utc.second()
    )
}

/// Check a usage window before asking the server: both ends on a UTC hour
/// boundary, the end after the start, at most 14 days apart. Returns both
/// ends in the form the API takes.
pub fn usage_window(starting_on: &str, ending_before: &str) -> Result<(String, String)> {
    let parse =
        |name: &str, raw: &str| {
            let instant = parse_instant(raw)
                .map_err(|reason| CliError::with_details(format!("Invalid {name}"), reason))?;
            if instant.minute() != 0 || instant.second() != 0 || instant.nanosecond() != 0 {
                return Err(CliError::with_details(
                    format!("Invalid {name}"),
                    format!(
                        "'{raw}' is not on a UTC hour boundary. Use a time such as {}.",
                        to_rfc3339_seconds(instant.replace_time(
                            Time::from_hms(instant.hour(), 0, 0).expect("valid hour")
                        ))
                    ),
                ));
            }
            Ok(instant)
        };
    let start = parse("STARTING_ON", starting_on)?;
    let end = parse("ENDING_BEFORE", ending_before)?;
    if end <= start {
        return Err(CliError::with_details(
            "Invalid usage window",
            "ENDING_BEFORE must be later than STARTING_ON.",
        ));
    }
    if end - start > Duration::days(MAX_USAGE_WINDOW_DAYS) {
        return Err(CliError::with_details(
            "Invalid usage window",
            format!(
                "The window is longer than {MAX_USAGE_WINDOW_DAYS} days. Ask for several shorter windows."
            ),
        ));
    }
    Ok((to_rfc3339_seconds(start), to_rfc3339_seconds(end)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_dates_and_timestamps() {
        assert_eq!(
            to_rfc3339_seconds(parse_instant("2026-12-01").unwrap()),
            "2026-12-01T00:00:00Z"
        );
        assert_eq!(
            to_rfc3339_seconds(parse_instant("2026-12-01T08:30:00").unwrap()),
            "2026-12-01T08:30:00Z"
        );
        assert_eq!(
            to_rfc3339_seconds(parse_instant("2026-12-01T08:00:00+03:00").unwrap()),
            "2026-12-01T05:00:00Z"
        );
        assert_eq!(
            to_rfc3339_seconds(parse_instant(" 2026-12-01T08:00:00.000Z ").unwrap()),
            "2026-12-01T08:00:00Z"
        );
    }

    #[test]
    fn rejects_other_text() {
        for bad in [
            "",
            "yesterday",
            "2026-13-01",
            "2026-02-30",
            "01-12-2026",
            "2026-12-01 08:00",
        ] {
            assert!(parse_instant(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_valid_window_is_normalised_to_utc() {
        assert_eq!(
            usage_window("2026-12-01", "2026-12-15T00:00:00Z").unwrap(),
            (
                "2026-12-01T00:00:00Z".to_string(),
                "2026-12-15T00:00:00Z".to_string()
            )
        );
        assert_eq!(
            usage_window("2026-12-01T03:00:00+03:00", "2026-12-01T01:00:00Z").unwrap(),
            (
                "2026-12-01T00:00:00Z".to_string(),
                "2026-12-01T01:00:00Z".to_string()
            )
        );
    }

    #[test]
    fn a_time_off_the_hour_is_refused_with_a_suggestion() {
        let error = usage_window("2026-12-01T00:30:00Z", "2026-12-02").unwrap_err();
        assert_eq!(error.message, "Invalid STARTING_ON");
        assert!(error.details.unwrap().contains("2026-12-01T00:00:00Z"));
        let error = usage_window("2026-12-01", "2026-12-02T00:00:01Z").unwrap_err();
        assert_eq!(error.message, "Invalid ENDING_BEFORE");
        // An offset that is not a whole hour moves the time off the boundary.
        assert!(usage_window("2026-12-01T00:00:00+05:30", "2026-12-02").is_err());
    }

    #[test]
    fn the_window_must_run_forward_and_span_at_most_14_days() {
        assert_eq!(
            usage_window("2026-12-02", "2026-12-02")
                .unwrap_err()
                .message,
            "Invalid usage window"
        );
        assert!(usage_window("2026-12-02", "2026-12-01").is_err());
        assert!(usage_window("2026-12-01", "2026-12-15").is_ok());
        let error = usage_window("2026-12-01", "2026-12-15T01:00:00Z").unwrap_err();
        assert!(error.details.unwrap().contains("14 days"));
    }
}
