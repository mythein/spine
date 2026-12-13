//! Checkpoint paths: `spine://<run id>/<kind>/<name>`.

use std::fmt;
use std::str::FromStr;

use clap::ValueEnum;

use crate::error::CliError;

pub const SCHEME: &str = "spine://";
pub const PATH_FORMAT_HINT: &str =
    "A checkpoint path looks like spine://<run-id>/weights/<name> (training checkpoint) \
     or spine://<run-id>/sampler_weights/<name> (serving checkpoint).";

/// What a checkpoint holds. The path segment and the API's
/// `checkpoint_type` differ: `weights` is `training`, `sampler_weights` is
/// `sampler`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CheckpointKind {
    #[value(name = "weights", alias = "training")]
    Training,
    #[value(name = "sampler_weights", alias = "sampler")]
    Sampler,
}

impl CheckpointKind {
    pub fn segment(self) -> &'static str {
        match self {
            CheckpointKind::Training => "weights",
            CheckpointKind::Sampler => "sampler_weights",
        }
    }

    pub fn api_type(self) -> &'static str {
        match self {
            CheckpointKind::Training => "training",
            CheckpointKind::Sampler => "sampler",
        }
    }

    fn from_segment(segment: &str) -> Option<Self> {
        match segment {
            "weights" => Some(CheckpointKind::Training),
            "sampler_weights" => Some(CheckpointKind::Sampler),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointPath {
    pub run_id: String,
    pub kind: CheckpointKind,
    pub name: String,
}

impl CheckpointPath {
    /// The path segments of this checkpoint in the API, followed by `tail`
    /// (for example `["publish"]`).
    pub fn api_segments<'a>(&'a self, tail: &[&'a str]) -> Vec<&'a str> {
        let mut segments = vec![
            "v1",
            "training_runs",
            &self.run_id,
            "checkpoints",
            self.kind.segment(),
            &self.name,
        ];
        segments.extend_from_slice(tail);
        segments
    }

    /// The directory a download of this checkpoint goes into.
    pub fn directory_name(&self) -> String {
        format!("{}_{}_{}", self.run_id, self.kind.segment(), self.name)
    }
}

impl fmt::Display for CheckpointPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{SCHEME}{}/{}/{}",
            self.run_id,
            self.kind.segment(),
            self.name
        )
    }
}

impl FromStr for CheckpointPath {
    type Err = CliError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let invalid =
            || CliError::with_details(format!("Invalid checkpoint path: {raw}"), PATH_FORMAT_HINT);
        let rest = raw.strip_prefix(SCHEME).ok_or_else(invalid)?;
        let parts: Vec<&str> = rest.split('/').collect();
        let [run_id, kind, name] = parts.as_slice() else {
            return Err(invalid());
        };
        let kind = CheckpointKind::from_segment(kind).ok_or_else(invalid)?;
        if !is_plain_name(run_id) || !is_plain_name(name) {
            return Err(invalid());
        }
        Ok(Self {
            run_id: run_id.to_string(),
            kind,
            name: name.to_string(),
        })
    }
}

/// Run ids and checkpoint names become directory names on download, so they
/// may not be empty, a dot entry, or contain separators or control
/// characters.
fn is_plain_name(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && !value
            .chars()
            .any(|c| c == '/' || c == '\\' || c.is_control() || c.is_whitespace())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_both_kinds() {
        let path: CheckpointPath = "spine://run-1/weights/0001".parse().unwrap();
        assert_eq!(path.run_id, "run-1");
        assert_eq!(path.kind, CheckpointKind::Training);
        assert_eq!(path.name, "0001");
        assert_eq!(path.to_string(), "spine://run-1/weights/0001");
        assert_eq!(path.directory_name(), "run-1_weights_0001");
        assert_eq!(
            path.api_segments(&["ttl"]),
            [
                "v1",
                "training_runs",
                "run-1",
                "checkpoints",
                "weights",
                "0001",
                "ttl"
            ]
        );

        let path: CheckpointPath = "spine://run-1/sampler_weights/final".parse().unwrap();
        assert_eq!(path.kind, CheckpointKind::Sampler);
        assert_eq!(path.kind.api_type(), "sampler");
    }

    #[test]
    fn rejects_everything_else() {
        for bad in [
            "",
            "run-1/weights/0001",
            "http://run-1/weights/0001",
            "spine://run-1/weights",
            "spine://run-1/weights/a/b",
            "spine://run-1/other/0001",
            "spine:///weights/0001",
            "spine://run-1/weights/",
            "spine://../weights/0001",
            "spine://run-1/weights/..",
            "spine://run 1/weights/0001",
            "spine://run-1/weights/a\\b",
        ] {
            let error = bad.parse::<CheckpointPath>().unwrap_err();
            assert!(
                error.message.starts_with("Invalid checkpoint path"),
                "{bad}"
            );
            assert_eq!(error.details.as_deref(), Some(PATH_FORMAT_HINT));
        }
    }
}
