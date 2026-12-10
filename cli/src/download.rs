//! Fetching a signed link into a file.

use std::fs::File;
use std::io::{self, IsTerminal, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use crate::error::{CliError, Result};
use crate::http::parse_download_url;
use crate::output::format_size;

const CHUNK: usize = 64 * 1024;
const PROGRESS_EVERY: Duration = Duration::from_millis(150);

/// Download `raw_url` to `destination` and return the number of bytes
/// written. A file that could not be completed is removed again. Progress is
/// drawn on standard error when `progress` is set and that is a terminal.
pub fn fetch_to_file(
    agent: &ureq::Agent,
    raw_url: &str,
    destination: &Path,
    label: &str,
    progress: bool,
) -> Result<u64> {
    let url = parse_download_url(raw_url)?;
    let response = agent.request_url("GET", &url).call().map_err(|error| {
        let reason = match error {
            ureq::Error::Status(status, _) => format!("the link answered with HTTP {status}"),
            ureq::Error::Transport(transport) => transport.to_string(),
        };
        CliError::with_details(
            format!("Could not download {label}"),
            format!("{reason}. Download links expire; run the command again for a fresh one."),
        )
    })?;
    let total: Option<u64> = response
        .header("Content-Length")
        .and_then(|value| value.parse().ok());

    let outcome = copy_to_file(
        response.into_reader(),
        destination,
        label,
        total,
        progress && io::stderr().is_terminal(),
    );
    if outcome.is_err() {
        let _ = std::fs::remove_file(destination);
    }
    outcome.map_err(|e| {
        CliError::with_details(
            format!("Could not save {label}"),
            format!("{}: {e}", destination.display()),
        )
    })
}

fn copy_to_file(
    mut reader: impl Read,
    destination: &Path,
    label: &str,
    total: Option<u64>,
    draw: bool,
) -> io::Result<u64> {
    let mut file = File::create(destination)?;
    let mut buffer = vec![0u8; CHUNK];
    let mut written: u64 = 0;
    let mut last_draw = Instant::now();
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read])?;
        written += read as u64;
        if draw && last_draw.elapsed() >= PROGRESS_EVERY {
            draw_progress(label, written, total);
            last_draw = Instant::now();
        }
    }
    file.flush()?;
    if draw {
        draw_progress(label, written, total);
        let _ = writeln!(io::stderr());
    }
    if let Some(total) = total {
        if written != total {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("the download ended after {written} of {total} bytes"),
            ));
        }
    }
    Ok(written)
}

fn draw_progress(label: &str, written: u64, total: Option<u64>) {
    let line = match total {
        Some(total) if total > 0 => format!(
            "{label}: {} of {} ({}%)",
            format_size(written),
            format_size(total),
            written.saturating_mul(100) / total
        ),
        _ => format!("{label}: {}", format_size(written)),
    };
    let mut stderr = io::stderr().lock();
    let _ = write!(stderr, "\r\x1b[2K{line}");
    let _ = stderr.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_everything_and_reports_the_size() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("out.bin");
        let data = vec![7u8; CHUNK * 2 + 5];
        let written =
            copy_to_file(&data[..], &destination, "x", Some(data.len() as u64), false).unwrap();
        assert_eq!(written, data.len() as u64);
        assert_eq!(std::fs::read(&destination).unwrap(), data);
    }

    #[test]
    fn a_short_body_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("out.bin");
        let error = copy_to_file(&b"abc"[..], &destination, "x", Some(10), false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }
}
