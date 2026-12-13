//! The command tree and its help text.

use std::path::PathBuf;

use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};

use crate::output::Format;
use crate::paths::CheckpointKind;

const ENVIRONMENT_HELP: &str = "\
Environment:
  SPINE_API_KEY           API key to use; takes precedence over the stored credential
  SPINE_BASE_URL          API base URL (default: https://api.mythein.com)
  SPINE_CONSOLE_URL       Web console base URL (default: https://mythein.com)
  SPINE_CREDENTIALS_FILE  Credentials file (default: ~/.spine/credentials.json)";

const ENGINE_NOTE: &str = "\
These commands use the training engine's part of the Spine API, which is \
specified (docs/api.md in the source repository) but may not be served yet.";

/// Command-line tool for the Spine training and serving API.
#[derive(Debug, Parser)]
#[command(
    name = "spine",
    version,
    about,
    after_help = ENVIRONMENT_HELP,
    disable_help_subcommand = true,
    max_term_width = 100
)]
pub struct Cli {
    /// Output format
    #[arg(
        short = 'f',
        long,
        value_enum,
        default_value_t = Format::Table,
        global = true
    )]
    pub format: Format,

    /// Without a command, a terminal opens the full-screen interface.
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Manage authentication credentials
    #[command(subcommand)]
    Auth(AuthCommand),

    /// View the balance, GPU prices and usage
    #[command(subcommand)]
    Billing(BillingCommand),

    /// Manage checkpoints (needs the training engine API)
    #[command(subcommand, after_help = ENGINE_NOTE)]
    Checkpoint(CheckpointCommand),

    /// Manage sessions (needs the training engine API)
    #[command(subcommand, after_help = ENGINE_NOTE)]
    Session(SessionCommand),

    /// Manage tasks: a goal, its instructions and the files that describe it
    ///
    /// A task is what you want a model to learn to decide. It is the same
    /// task in the web console and here: what you create or upload in one
    /// shows up in the other, for your organization only.
    #[command(subcommand)]
    Task(TaskCommand),

    /// Train a task and follow how far the run is
    ///
    /// A run trains a model for one task, within the GPU-hours you allow.
    /// It is the same run in the web console and here: start it in one and
    /// follow it in the other.
    #[command(subcommand)]
    Run(RunCommand),

    /// See the models your runs trained, and ask one for a decision
    ///
    /// A run that finishes leaves a model. You see how it was trained and
    /// how it did against the current method, and you can have it served.
    /// A served model answers 'spine model decide'.
    #[command(subcommand)]
    Model(ModelCommand),

    /// Show the version of this tool
    Version,
}

/// The text of a task. On `update`, an option given as "" clears that text.
#[derive(Debug, Args)]
pub struct TaskFields {
    /// A short name for the task
    #[arg(long, value_name = "TEXT")]
    pub name: Option<String>,

    /// What the model should learn to decide
    #[arg(long, value_name = "TEXT")]
    pub goal: Option<String>,

    /// How the result will be judged
    #[arg(long, value_name = "TEXT")]
    pub success: Option<String>,

    /// What is done today; the result is compared with it
    #[arg(long, value_name = "TEXT")]
    pub current_method: Option<String>,

    /// Limits a decision must respect
    #[arg(long, value_name = "TEXT")]
    pub constraints: Option<String>,

    /// Anything else to know: how the data is to be read, what to leave out
    #[arg(long, value_name = "TEXT", conflicts_with = "instructions_file")]
    pub instructions: Option<String>,

    /// Read the instructions from a text file
    #[arg(long, value_name = "FILE")]
    pub instructions_file: Option<PathBuf>,
}

/// Which of a task's two folders a file belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum FileKind {
    /// Records to learn from: logs, tables, exports
    Data,
    /// Documents that explain the work: rules, notes, manuals
    Knowledge,
}

impl FileKind {
    pub fn as_str(self) -> &'static str {
        match self {
            FileKind::Data => "data",
            FileKind::Knowledge => "knowledge",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum ModelCommand {
    /// List the models of your organization
    List {
        /// Only the models that are served now
        #[arg(long)]
        served: bool,
    },

    /// Show a model: how it was trained, how it did and whether it is served
    Info { model_id: String },

    /// Give a model another name
    Rename { model_id: String, name: String },

    /// Turn serving on for a model, so that it answers
    #[command(visible_alias = "enable")]
    Serve {
        model_id: String,

        /// The numbers the model answers in: fp32 (the default), bf16, or nvfp4 (4-bit
        /// weights from the model's own, on GPUs with FP4 tensor cores)
        #[arg(long, value_parser = ["fp32", "bf16", "nvfp4"])]
        precision: Option<String>,

        /// With --precision nvfp4: the layers' inputs in 4 bits too
        #[arg(long, requires = "precision")]
        nvfp4_activations: bool,
    },

    /// Turn serving off for a model. The model itself is kept
    #[command(visible_alias = "disable")]
    Stop { model_id: String },

    /// Show how to call a model from your own code
    ///
    /// Prints the requests a served model answers: a decision for a state,
    /// and a question in words through the OpenAI-compatible route.
    Use { model_id: String },

    /// Ask a served model a question in words
    ///
    /// The answer is written from the model's own decision. This is the
    /// OpenAI-compatible chat route; software that needs the decision itself
    /// calls 'spine model decide'.
    Ask {
        model_id: String,

        /// The question
        question: String,
    },

    /// Ask a served model what to do in a state
    ///
    /// The answer is the model's own decision: no language model is asked.
    /// It carries a decision id to report the outcome against with
    /// 'spine model outcome'.
    Decide {
        model_id: String,

        /// The state, as JSON, as @FILE, or - to read it from standard input
        #[arg(long, value_name = "JSON")]
        state: String,

        /// What was done in this state, to compare with the model's decision
        #[arg(long, value_name = "JSON")]
        taken: Option<String>,

        /// How long the decision may search, in milliseconds; 0 asks the
        /// network alone, the fastest answer. Without it, the model's own
        /// setting
        #[arg(long, value_name = "MS", value_parser = clap::value_parser!(u32).range(0..=10_000))]
        search_budget_ms: Option<u32>,
    },

    /// Report what happened after a decision
    ///
    /// The reward it earned, what happened in your own words (JSON), or
    /// both. Outcomes are kept with the decision for drift and retraining.
    Outcome {
        /// The decision_id a decision gave
        decision_id: String,

        /// What the decision earned, in the units the task is scored in
        #[arg(long, allow_hyphen_values = true)]
        reward: Option<f64>,

        /// What happened, as JSON, as @FILE, or - to read it from standard input
        #[arg(long, value_name = "JSON")]
        outcome: Option<String>,
    },

    /// Delete a model permanently
    Delete {
        model_id: String,

        /// Do not ask for confirmation
        #[arg(short = 'y', long)]
        yes: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum RunCommand {
    /// List the runs of your organization
    List {
        /// Only the runs of this task
        #[arg(long, value_name = "TASK_ID")]
        task: Option<String>,
    },

    /// Start training a task
    Start {
        task_id: String,

        /// The most GPU-hours the run may use
        #[arg(long, value_name = "HOURS")]
        max_gpu_hours: String,

        /// Require a training device or let the platform place the run (cuda is not open yet)
        #[arg(long, value_parser = ["auto", "cpu", "cuda"])]
        device: Option<String>,

        /// Select the learning algorithm or let the platform choose
        #[arg(long, value_parser = ["auto", "vtrace", "ppo", "mcts"])]
        algorithm: Option<String>,

        /// Select the optimizer or let the platform choose (Adam)
        #[arg(long, value_parser = ["auto", "adam", "adamw", "muon"])]
        optimizer: Option<String>,

        /// The numbers the model trains in: fp32 (the default), bf16 (mixed precision on
        /// GPU tensor cores; fp32 on the CPU) or fp64 (the reference, slow on GPUs)
        #[arg(long, value_parser = ["auto", "fp64", "fp32", "bf16"])]
        precision: Option<String>,

        /// The numbers practice episodes are played in: as the model trains (auto), or nvfp4,
        /// 4-bit inference on GPUs with FP4 tensor cores (not with ppo or fp64)
        #[arg(long, value_parser = ["auto", "nvfp4"])]
        rollout_precision: Option<String>,

        /// Follow the run with a progress bar until it ends
        #[arg(long)]
        watch: bool,

        /// Seconds between looks at the run, with --watch
        #[arg(long, default_value_t = 3, value_name = "SECONDS")]
        interval: u64,
    },

    /// Show a run: where it is and, once it has ended, its result
    Info { run_id: String },

    /// Follow a run with a progress bar until it ends
    ///
    /// Exits with 0 when the run finished and with 1 when it failed or was
    /// cancelled. Stopping this command does not stop the run.
    Watch {
        run_id: String,

        /// Seconds between looks at the run
        #[arg(long, default_value_t = 3, value_name = "SECONDS")]
        interval: u64,
    },

    /// Stop a run
    Cancel {
        run_id: String,

        /// Do not ask before cancelling
        #[arg(short = 'y', long)]
        yes: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum TaskCommand {
    /// List the tasks of your organization
    List,

    /// Create a task, and upload its files
    ///
    /// --goal is required. --data and --knowledge may be repeated; each file
    /// is uploaded straight to storage under its own name.
    Create {
        #[command(flatten)]
        fields: TaskFields,

        /// A data file to upload (repeatable): CSV, Excel (.xlsx), JSON, JSON Lines
        #[arg(long, value_name = "FILE")]
        data: Vec<PathBuf>,

        /// A knowledge file to upload (repeatable): Markdown, Word (.docx), text
        #[arg(long, value_name = "FILE")]
        knowledge: Vec<PathBuf>,
    },

    /// Show a task and its files
    Info {
        #[arg(value_name = "TASK_ID")]
        task_id: String,
    },

    /// Change the text of a task
    Update {
        #[arg(value_name = "TASK_ID")]
        task_id: String,

        #[command(flatten)]
        fields: TaskFields,
    },

    /// Upload files to a task
    Upload {
        #[arg(value_name = "TASK_ID")]
        task_id: String,

        #[arg(value_name = "FILE", required = true)]
        files: Vec<PathBuf>,

        /// The folder the files belong to
        #[arg(long, value_enum, default_value_t = FileKind::Data)]
        kind: FileKind,
    },

    /// Download a task as a folder: task.json, data/ and knowledge/
    Download {
        #[arg(value_name = "TASK_ID")]
        task_id: String,

        /// Directory to write to (default: a folder named after the task)
        #[arg(short = 'o', long, value_name = "DIR")]
        output: Option<PathBuf>,

        /// Write into a directory that is not empty
        #[arg(long)]
        force: bool,
    },

    /// Remove one file from a task
    RemoveFile {
        #[arg(value_name = "TASK_ID")]
        task_id: String,

        #[arg(value_name = "NAME")]
        name: String,

        /// The folder the file is in
        #[arg(long, value_enum, default_value_t = FileKind::Data)]
        kind: FileKind,
    },

    /// Delete a task and its files permanently
    Delete {
        #[arg(value_name = "TASK_ID")]
        task_id: String,

        /// Do not ask for confirmation
        #[arg(short = 'y', long)]
        yes: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum AuthCommand {
    /// Initiate the authentication flow to store credentials for the Spine SDK
    ///
    /// Prints the web console page that creates an API key named after this
    /// machine, asks for the key (the input is hidden), checks it with the
    /// server and stores it as the default credential. Refuses when a default
    /// credential is already stored: log out first.
    Login,

    /// Clear stored Spine credentials
    ///
    /// Removes the default credential from this machine. The API key itself
    /// stays active on the server unless --revoke is given; the command says
    /// where it can be deleted.
    Logout {
        /// Also revoke the API key on the server, for every machine that uses it
        #[arg(long)]
        revoke: bool,
    },

    /// Check local credential availability and live access to Spine
    ///
    /// Exits with an error when no credential is available or the server
    /// does not accept it.
    Status,

    /// Show the user and organization of the active credential
    Whoami,
}

#[derive(Debug, Subcommand)]
pub enum BillingCommand {
    /// Show the prepaid balance
    Balance,

    /// Show the price of each GPU type per GPU-hour
    Prices,

    /// Show hourly GPU usage and its cost for a time window
    ///
    /// STARTING_ON (inclusive) and ENDING_BEFORE (exclusive) are RFC 3339
    /// timestamps on UTC hour boundaries, for example 2026-12-01T00:00:00Z,
    /// at most 14 days apart. A plain date such as 2026-12-01 means midnight
    /// UTC. There is one row per hour, usage type, GPU type, base model,
    /// session and user. The table shows the main columns and a total; JSON
    /// and CSV carry every field the server returns. There are no filter
    /// options: export the window and filter the CSV or JSON.
    Usage {
        /// Start of the window (inclusive)
        starting_on: String,

        /// End of the window (exclusive)
        ending_before: String,

        /// Write the rows as CSV to PATH instead of a table or JSON ('-' for standard output)
        #[arg(long, value_name = "PATH")]
        csv: Option<String>,
    },

    /// Show how much storage the organization's checkpoints take (needs the training engine API)
    #[command(after_help = ENGINE_NOTE)]
    CheckpointStorage {
        /// Write the rows as CSV to PATH instead of a table or JSON ('-' for standard output)
        #[arg(long, value_name = "PATH")]
        csv: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum CheckpointCommand {
    /// List checkpoints
    ///
    /// With --run-id, lists the checkpoints of that training run; otherwise
    /// the checkpoints of all runs, newest first.
    List {
        /// Only the checkpoints of this training run
        #[arg(long, value_name = "ID")]
        run_id: Option<String>,

        /// Most checkpoints to show when listing all runs (0 shows all)
        #[arg(long, default_value_t = 20, value_name = "N")]
        limit: u64,
    },

    /// Show the details of a checkpoint
    Info {
        /// Checkpoint path, for example spine://<run-id>/weights/<name>
        checkpoint_path: String,
    },

    /// Delete checkpoints permanently
    ///
    /// Give the checkpoints by path, or give --run-id to delete a training
    /// run's checkpoints, optionally narrowed by --type, --before and
    /// --after. The command lists what it will delete and asks before doing
    /// it. Deleting cannot be undone.
    #[command(group(ArgGroup::new("target").required(true).args(["checkpoint_paths", "run_id"])))]
    Delete {
        /// Checkpoint paths to delete
        #[arg(value_name = "CHECKPOINT_PATH")]
        checkpoint_paths: Vec<String>,

        /// Delete the checkpoints of this training run
        #[arg(long, value_name = "ID", conflicts_with = "checkpoint_paths")]
        run_id: Option<String>,

        /// With --run-id: only this kind of checkpoint
        #[arg(
            long = "type",
            value_enum,
            value_name = "TYPE",
            conflicts_with = "checkpoint_paths"
        )]
        checkpoint_type: Option<CheckpointKind>,

        /// With --run-id: only checkpoints created before this time (UTC; a date or RFC 3339)
        #[arg(long, value_name = "TIME", conflicts_with = "checkpoint_paths")]
        before: Option<String>,

        /// With --run-id: only checkpoints created after this time (UTC; a date or RFC 3339)
        #[arg(long, value_name = "TIME", conflicts_with = "checkpoint_paths")]
        after: Option<String>,

        /// Do not ask for confirmation
        #[arg(short = 'y', long)]
        yes: bool,
    },

    /// Download the files of a checkpoint
    ///
    /// The files go into a new directory named after the checkpoint
    /// (<run-id>_<kind>_<name>) inside the output directory. The server may
    /// need a while to prepare them.
    Download {
        /// Checkpoint path, for example spine://<run-id>/weights/<name>
        checkpoint_path: String,

        /// Directory to create the checkpoint directory in (default: the current directory)
        #[arg(short = 'o', long, value_name = "DIR")]
        output: Option<PathBuf>,

        /// Replace the checkpoint directory if it already exists
        #[arg(long)]
        force: bool,
    },

    /// Make a checkpoint usable by anyone who has its path
    Publish {
        /// Checkpoint path, for example spine://<run-id>/weights/<name>
        checkpoint_path: String,
    },

    /// Make a published checkpoint private again
    Unpublish {
        /// Checkpoint path, for example spine://<run-id>/weights/<name>
        checkpoint_path: String,
    },

    /// Set or remove the time after which a checkpoint is deleted
    #[command(group(ArgGroup::new("change").required(true).args(["ttl", "remove"])))]
    SetTtl {
        /// Checkpoint path, for example spine://<run-id>/weights/<name>
        checkpoint_path: String,

        /// Expire the checkpoint this many seconds from now
        #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u64).range(1..))]
        ttl: Option<u64>,

        /// Remove the expiry, so the checkpoint is kept until it is deleted
        #[arg(long)]
        remove: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum SessionCommand {
    /// Export the timeline of a session as a trace file
    ///
    /// The server builds a trace of the session's requests; this command
    /// waits for it and downloads it. With --url-only it prints the download
    /// link instead, which expires.
    ExportTrace {
        /// Session ID
        session_id: String,

        /// File to write (default: ./<session-id>.trace)
        #[arg(short = 'o', long, value_name = "PATH", conflicts_with = "url_only")]
        output: Option<PathBuf>,

        /// Print the download link instead of downloading the trace
        #[arg(long)]
        url_only: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn the_command_tree_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn the_format_option_is_accepted_before_and_after_the_command() {
        for arguments in [
            ["spine", "-f", "json", "auth", "whoami"],
            ["spine", "auth", "whoami", "-f", "json"],
            ["spine", "auth", "--format", "json", "whoami"],
        ] {
            let cli = Cli::try_parse_from(arguments).unwrap();
            assert_eq!(cli.format, Format::Json);
        }
        let cli = Cli::try_parse_from(["spine", "auth", "whoami"]).unwrap();
        assert_eq!(cli.format, Format::Table);
    }

    #[test]
    fn delete_needs_paths_or_a_run_and_not_both() {
        let parse = |arguments: &[&str]| {
            Cli::try_parse_from(["spine", "checkpoint", "delete"].iter().chain(arguments))
        };
        assert!(parse(&[]).is_err());
        assert!(parse(&["spine://r/weights/1"]).is_ok());
        assert!(parse(&["--run-id", "r"]).is_ok());
        assert!(parse(&["--run-id", "r", "spine://r/weights/1"]).is_err());
        assert!(parse(&["spine://r/weights/1", "--before", "2026-01-01"]).is_err());
        assert!(parse(&[
            "--run-id",
            "r",
            "--type",
            "weights",
            "--before",
            "2026-01-01"
        ])
        .is_ok());
        assert!(parse(&["--run-id", "r", "--type", "other"]).is_err());
    }

    #[test]
    fn set_ttl_needs_exactly_one_of_ttl_and_remove() {
        let parse = |arguments: &[&str]| {
            Cli::try_parse_from(
                ["spine", "checkpoint", "set-ttl", "spine://r/weights/1"]
                    .iter()
                    .chain(arguments),
            )
        };
        assert!(parse(&[]).is_err());
        assert!(parse(&["--ttl", "3600"]).is_ok());
        assert!(parse(&["--remove"]).is_ok());
        assert!(parse(&["--ttl", "3600", "--remove"]).is_err());
        assert!(parse(&["--ttl", "0"]).is_err());
        assert!(parse(&["--ttl", "soon"]).is_err());
    }
}
