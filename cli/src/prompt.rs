//! Prompts: the API key at login and the yes/no before deleting.

use std::io::{self, BufRead, IsTerminal, Read, Write};

use crate::error::{CliError, Result};

const KEY_PROMPT: &str = "Paste your API key: ";

/// Ask for the API key without showing it. On a terminal every character
/// is echoed as `*`; without one (a pipe, a script) one line is read from
/// standard input. The prompt goes to standard error.
pub fn read_api_key() -> Result<String> {
    let mut stderr = io::stderr();
    let _ = write!(stderr, "{KEY_PROMPT}");
    let _ = stderr.flush();

    let stdin = io::stdin();
    if !stdin.is_terminal() {
        let mut line = String::new();
        stdin
            .lock()
            .read_line(&mut line)
            .map_err(|e| CliError::with_details("Could not read the API key", e.to_string()))?;
        let _ = writeln!(stderr);
        return Ok(line.trim_end_matches(['\r', '\n']).to_string());
    }

    let outcome = read_masked(&mut stdin.lock(), &mut stderr);
    let _ = writeln!(stderr);
    match outcome {
        Ok(MaskedOutcome::Entered(key)) => Ok(key),
        Ok(MaskedOutcome::Interrupted) => Err(CliError::interrupted()),
        Ok(MaskedOutcome::EndOfInput) => Err(CliError::new("Aborted")),
        Err(e) => Err(CliError::with_details(
            "Could not read the API key",
            e.to_string(),
        )),
    }
}

/// Restores the terminal's normal mode when dropped, on every way out.
struct RawMode;

impl RawMode {
    fn enable() -> io::Result<Self> {
        crossterm::terminal::enable_raw_mode()?;
        Ok(RawMode)
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = crossterm::terminal::disable_raw_mode();
    }
}

fn read_masked(input: &mut impl Read, echo: &mut impl Write) -> io::Result<MaskedOutcome> {
    let _raw = RawMode::enable()?;
    let mut masked = MaskedInput::default();
    let mut buffer = [0u8; 64];
    loop {
        let read = input.read(&mut buffer)?;
        if read == 0 {
            return Ok(MaskedOutcome::EndOfInput);
        }
        let outcome = masked.feed(&buffer[..read], echo)?;
        echo.flush()?;
        if let Some(outcome) = outcome {
            return Ok(outcome);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum MaskedOutcome {
    Entered(String),
    Interrupted,
    EndOfInput,
}

/// The line being typed at a masked prompt. Bytes arrive in whatever
/// chunks the terminal delivers; a pasted key is usually one chunk.
#[derive(Default)]
struct MaskedInput {
    bytes: Vec<u8>,
}

impl MaskedInput {
    fn feed(&mut self, chunk: &[u8], echo: &mut impl Write) -> io::Result<Option<MaskedOutcome>> {
        // Arrow keys and the like arrive as escape sequences: not input.
        if chunk.first() == Some(&0x1b) {
            return Ok(None);
        }
        for &byte in chunk {
            match byte {
                b'\r' | b'\n' => {
                    let key = String::from_utf8_lossy(&self.bytes).into_owned();
                    return Ok(Some(MaskedOutcome::Entered(key)));
                }
                0x03 => return Ok(Some(MaskedOutcome::Interrupted)),
                0x04 => return Ok(Some(MaskedOutcome::EndOfInput)),
                0x08 | 0x7f => {
                    // Remove one whole character, which may be several bytes.
                    let mut removed = false;
                    while let Some(last) = self.bytes.pop() {
                        removed = true;
                        if last & 0b1100_0000 != 0b1000_0000 {
                            break;
                        }
                    }
                    if removed {
                        echo.write_all(b"\x08 \x08")?;
                    }
                }
                byte if byte < 0x20 => {}
                byte => {
                    self.bytes.push(byte);
                    // One star per character: not for continuation bytes.
                    if byte & 0b1100_0000 != 0b1000_0000 {
                        echo.write_all(b"*")?;
                    }
                }
            }
        }
        Ok(None)
    }
}

/// Ask a yes/no question on standard error; only `y` or `yes` is a yes.
/// End of input counts as no.
#[allow(dead_code)]
pub fn confirm(question: &str) -> bool {
    let mut stderr = io::stderr();
    let _ = write!(stderr, "{question} [y/N]: ");
    let _ = stderr.flush();
    let mut line = String::new();
    if io::stdin().lock().read_line(&mut line).unwrap_or(0) == 0 {
        let _ = writeln!(stderr);
        return false;
    }
    matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_all(chunks: &[&[u8]]) -> (Option<MaskedOutcome>, String) {
        let mut masked = MaskedInput::default();
        let mut echo = Vec::new();
        for chunk in chunks {
            if let Some(outcome) = masked.feed(chunk, &mut echo).unwrap() {
                return (Some(outcome), String::from_utf8(echo).unwrap());
            }
        }
        (None, String::from_utf8(echo).unwrap())
    }

    #[test]
    fn a_pasted_key_is_echoed_as_stars() {
        let (outcome, echo) = feed_all(&[b"abc-", b"secret", b"\r"]);
        assert_eq!(outcome, Some(MaskedOutcome::Entered("abc-secret".into())));
        assert_eq!(echo, "**********");
    }

    #[test]
    fn backspace_removes_one_character_and_its_star() {
        let (outcome, echo) = feed_all(&[b"abX", b"\x7f", b"c\n"]);
        assert_eq!(outcome, Some(MaskedOutcome::Entered("abc".into())));
        assert_eq!(echo, "***\x08 \x08*");
        // Nothing to remove: nothing is erased on screen.
        let (_, echo) = feed_all(&[b"\x7f", b"\x08"]);
        assert_eq!(echo, "");
    }

    #[test]
    fn a_multi_byte_character_is_one_star_and_one_backspace() {
        let (outcome, echo) = feed_all(&["aé".as_bytes(), b"\x7f", b"\r"]);
        assert_eq!(outcome, Some(MaskedOutcome::Entered("a".into())));
        assert_eq!(echo, "**\x08 \x08");
    }

    #[test]
    fn escape_sequences_and_control_bytes_are_ignored() {
        let (outcome, echo) = feed_all(&[b"\x1b[A", b"a\tb", b"\r"]);
        assert_eq!(outcome, Some(MaskedOutcome::Entered("ab".into())));
        assert_eq!(echo, "**");
    }

    #[test]
    fn ctrl_c_and_ctrl_d_end_the_prompt() {
        assert_eq!(feed_all(&[b"ab\x03"]).0, Some(MaskedOutcome::Interrupted));
        assert_eq!(feed_all(&[b"ab\x04"]).0, Some(MaskedOutcome::EndOfInput));
    }

    #[test]
    fn a_paste_with_its_newline_ends_at_the_newline() {
        let (outcome, _) = feed_all(&[b"key-1\nleftover"]);
        assert_eq!(outcome, Some(MaskedOutcome::Entered("key-1".into())));
    }
}
