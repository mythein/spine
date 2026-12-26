//! The command tree and its help text.

use std::path::PathBuf;

use clap::{ArgGroup, Parser, Subcommand, ValueEnum};

use crate::output::Format;

const ENVIRONMENT_HELP: &str = "\
Environment:
  SPINE_API_KEY           API key to use; takes precedence over the stored credential
  SPINE_BASE_URL          API base URL (default: https://api.cerebellar.si)
  SPINE_CONSOLE_URL       Web console base URL (default: https://cerebellar.si)
  SPINE_CREDENTIALS_FILE  Credentials file (default: ~/.spine/credentials.json)
  SPINE_ACCEPT_TERMS      Set to 2026-12-19 to accept Terms of Use and Privacy Policy non-interactively
  SPINE_NO_AUTO_UPDATE    Set to 1 to disable automatic background updates
  LANGFUSE_PUBLIC_KEY     Langfuse public key for 'spine experience import langfuse'
  LANGFUSE_SECRET_KEY     Langfuse secret key for 'spine experience import langfuse'
  LANGFUSE_HOST           Langfuse base URL (default: https://cloud.langfuse.com)
  LANGSMITH_API_KEY       LangSmith API key for 'spine experience import langsmith'
  LANGSMITH_ENDPOINT      LangSmith API URL (default: https://api.smith.langchain.com)
  HF_TOKEN                Hugging Face token for private or gated Hub datasets";

/// Training Spine from the command line: verifiable environments, RL runs and policy serving.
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

    /// Output JSON (shorthand for --format json)
    #[arg(long, global = true, conflicts_with = "format")]
    pub json: bool,

    /// Accept the current Cerebellar Terms of Use and Privacy Policy (2026-12-19)
    #[arg(long, global = true)]
    pub accept_terms: bool,

    /// Without a command, a terminal opens the full-screen interface.
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Manage persistent projects and shared context
    #[command(subcommand)]
    Project(ProjectCommand),

    /// Manage experiences: create, update, monitor, and serve
    #[command(subcommand, visible_alias = "exp")]
    Experience(ExperienceCommand),

    /// Ask a live experience for a structured answer
    Decide {
        /// Experience ID
        #[arg(value_name = "ID")]
        id: String,

        /// The state, as JSON, as @FILE, or - to read it from standard input
        #[arg(long, value_name = "JSON")]
        state: String,

        /// What your current system did in this state, to compare with the answer
        #[arg(long, value_name = "JSON")]
        taken: Option<String>,

        /// How much compute effort to spend: fast, standard (default), or deep
        #[arg(long, value_parser = ["fast", "standard", "deep"])]
        effort: Option<String>,

        /// Session id for work that spans several steps (1..64 chars)
        #[arg(long, visible_alias = "session", value_name = "ID")]
        session_id: Option<String>,

        /// Reset session state for --session-id before deciding
        #[arg(long)]
        reset_session: bool,

        /// Multi-step feedback as JSON, @FILE, or - for standard input
        #[arg(long, value_name = "JSON")]
        feedback: Option<String>,
    },

    /// Ask a live experience a question in plain language
    Ask {
        /// Experience ID
        #[arg(value_name = "ID")]
        id: String,

        /// The question
        question: String,
    },

    /// Report how an answer turned out
    Outcome {
        /// The decision_id returned by 'spine decide'
        decision_id: String,

        /// How good the result was; higher is better
        #[arg(long, allow_hyphen_values = true)]
        reward: Option<f64>,

        /// What happened, as JSON, as @FILE, or - to read it from standard input
        #[arg(long, value_name = "JSON")]
        outcome: Option<String>,
    },

    /// Manage authentication credentials
    #[command(subcommand)]
    Auth(AuthCommand),

    /// Manage organizations, members, and team invitations
    #[command(subcommand)]
    Org(OrgCommand),

    /// View daily, weekly, all-time, and serving token usage
    Usage {
        /// Number of recent UTC days to include (1..90)
        #[arg(long, default_value_t = 14, value_parser = clap::value_parser!(u16).range(1..=90))]
        days: u16,
    },

    /// View the balance, plans, and usage
    #[command(subcommand)]
    Billing(BillingCommand),

    /// Run the stdio Model Context Protocol (MCP) server
    Mcp,

    /// Check for and install updates to spine
    Update {
        /// Check for a newer version without modifying the installed binary
        #[arg(long)]
        check: bool,

        /// Internal: perform throttled silent background update
        #[arg(long, hide = true)]
        background: bool,
    },

    /// Show the version of this tool
    Version,
}

#[derive(Debug, Subcommand)]
pub enum ProjectCommand {
    /// List projects in your organization
    List {
        /// Include archived projects
        #[arg(long)]
        include_archived: bool,
    },

    /// Create a persistent project with shared context
    Create {
        /// Project name
        #[arg(value_name = "NAME")]
        name: Option<String>,

        /// Project name (alternative to positional argument)
        #[arg(long = "name", value_name = "TEXT", conflicts_with = "name")]
        name_flag: Option<String>,

        /// Short summary of the project
        #[arg(long, value_name = "TEXT")]
        summary: String,

        /// Durable shared context for all experiences in this project
        #[arg(long, value_name = "TEXT", conflicts_with = "context_file")]
        context: Option<String>,

        /// Read shared project context from a text/Markdown file
        #[arg(long, value_name = "FILE")]
        context_file: Option<PathBuf>,

        /// Optional URL/CLI slug (derived from name when omitted)
        #[arg(long, value_name = "SLUG")]
        slug: Option<String>,
    },

    /// Show a project's saved context and its experiences
    Info {
        /// Project UUID or slug (defaults to .spine-project if set)
        #[arg(value_name = "PROJECT")]
        project: Option<String>,

        /// Include archived experiences
        #[arg(long)]
        include_archived: bool,
    },

    /// Update a project's name, summary, context, or status
    Update {
        /// Project UUID or slug
        #[arg(value_name = "PROJECT")]
        project: String,

        /// Updated project name
        #[arg(long, value_name = "TEXT")]
        name: Option<String>,

        /// Updated project summary
        #[arg(long, value_name = "TEXT")]
        summary: Option<String>,

        /// Updated shared context
        #[arg(long, value_name = "TEXT", conflicts_with_all = ["context_file", "clear_context"])]
        context: Option<String>,

        /// Read updated shared context from a file
        #[arg(long, value_name = "FILE", conflicts_with = "clear_context")]
        context_file: Option<PathBuf>,

        /// Clear the project's shared context
        #[arg(long)]
        clear_context: bool,

        /// Project lifecycle status: active or archived
        #[arg(long, value_parser = ["active", "archived"])]
        status: Option<String>,
    },

    /// Set, inspect, or clear the default project (.spine-project) in this folder
    Use {
        /// Project UUID or slug to set as default
        #[arg(value_name = "PROJECT")]
        project: Option<String>,

        /// Remove the workspace default project (.spine-project)
        #[arg(long, conflicts_with = "project")]
        clear: bool,
    },
}

/// File kind for Experience uploads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ExperienceFileKind {
    /// Records to learn from: logs, tables, exports
    Data,
    /// Documents that explain the problem: rules, notes, manuals
    Context,
}

/// Kind of update sent to an Always-On Experience.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ExperienceUpdateKind {
    Progress,
    Blocker,
    #[value(name = "goal_change", alias = "goal-change")]
    GoalChange,
    Answer,
    Feedback,
    Data,
}

#[derive(Debug, Subcommand)]
pub enum ExperienceCommand {
    /// List experiences across your organization or inside one project
    List {
        /// Filter by project UUID or slug
        #[arg(long, value_name = "PROJECT")]
        project: Option<String>,

        /// Include archived experiences
        #[arg(long)]
        include_archived: bool,
    },

    /// Create an experience and start training immediately
    Create {
        /// Experience name (optional; derived from brief when omitted)
        #[arg(value_name = "NAME")]
        name: Option<String>,

        /// Experience name (alternative to positional argument)
        #[arg(long = "name", value_name = "TEXT", conflicts_with = "name")]
        name_flag: Option<String>,

        /// Project UUID or slug (defaults to .spine-project if set)
        #[arg(long, value_name = "PROJECT")]
        project: Option<String>,

        /// Brief describing the goal, in your own words
        #[arg(long, value_name = "TEXT", conflicts_with = "brief_file")]
        brief: Option<String>,

        /// Read the onboarding brief from a file
        #[arg(long, value_name = "FILE")]
        brief_file: Option<PathBuf>,

        /// How to tell a better result from a worse one
        #[arg(long, visible_alias = "success", value_name = "TEXT")]
        success_criteria: Option<String>,

        /// What is done today (used as comparison baseline)
        #[arg(long, value_name = "TEXT")]
        current_method: Option<String>,

        /// Hard limits every answer must respect
        #[arg(long, value_name = "TEXT")]
        constraints: Option<String>,

        /// Data file to upload before training starts (repeatable)
        #[arg(long = "file", value_name = "FILE")]
        files: Vec<PathBuf>,

        /// Context document to upload before training starts (repeatable)
        #[arg(long = "context-file", value_name = "FILE")]
        context_files: Vec<PathBuf>,

        /// Disable automatic live serving of winning models
        #[arg(long)]
        no_auto_serve: bool,

        /// Do not automatically resume training when updates arrive
        #[arg(long)]
        no_auto_resume: bool,

        /// Cumulative usage cap for this experience (optional)
        #[arg(long, value_name = "LIMIT", hide = true)]
        budget_cap: Option<String>,

        /// Per-round usage slice for this experience (optional)
        #[arg(long, value_name = "LIMIT", hide = true)]
        run_budget: Option<String>,

        /// Hours of inactivity before a live model auto-sleeps (1..8760)
        #[arg(long, value_name = "HOURS", value_parser = clap::value_parser!(u64).range(1..=8760))]
        idle_sleep_hours: Option<u64>,

        /// Create in idle state without starting training immediately
        #[arg(long)]
        no_start: bool,
    },

    /// Show high-level status, questions, live state, and schemas for an experience
    #[command(visible_alias = "info")]
    Status {
        /// Experience UUID
        #[arg(value_name = "EXPERIENCE_ID")]
        experience_id: String,

        /// Follow status until ready, paused, or needing input
        #[arg(long)]
        watch: bool,

        /// Seconds between status checks with --watch
        #[arg(long, default_value_t = 3, value_name = "SECONDS")]
        interval: u64,
    },

    /// Send a progress update, blocker, answer, or new files to an experience
    Update {
        /// Experience UUID
        #[arg(value_name = "EXPERIENCE_ID")]
        experience_id: String,

        /// Update message
        #[arg(value_name = "MESSAGE")]
        message: Option<String>,

        /// Update message (alternative to positional argument)
        #[arg(long = "message", value_name = "TEXT", conflicts_with = "message")]
        message_flag: Option<String>,

        /// Read the update message from a file
        #[arg(long, value_name = "FILE", conflicts_with_all = ["message", "message_flag"])]
        message_file: Option<PathBuf>,

        /// Kind of update
        #[arg(long, value_enum, default_value_t = ExperienceUpdateKind::Progress)]
        kind: ExperienceUpdateKind,

        /// Data file to attach and upload (repeatable)
        #[arg(long = "file", value_name = "FILE")]
        files: Vec<PathBuf>,

        /// Context document to attach and upload (repeatable)
        #[arg(long = "context-file", value_name = "FILE")]
        context_files: Vec<PathBuf>,

        /// Record the update without triggering resumed training
        #[arg(long)]
        no_resume: bool,
    },

    /// Show the ordered update journal for an experience
    #[command(visible_alias = "updates")]
    History {
        /// Experience UUID
        #[arg(value_name = "EXPERIENCE_ID")]
        experience_id: String,

        /// Maximum updates to display (1..200)
        #[arg(long, default_value_t = 50, value_name = "N", value_parser = clap::value_parser!(u64).range(1..=200))]
        limit: u64,
    },

    /// List files attached to an experience
    Files {
        /// Experience UUID
        #[arg(value_name = "EXPERIENCE_ID")]
        experience_id: String,
    },

    /// Upload files to an experience
    Upload {
        /// Experience UUID
        #[arg(value_name = "EXPERIENCE_ID")]
        experience_id: String,

        /// Local file paths to upload
        #[arg(value_name = "FILE", required = true)]
        files: Vec<PathBuf>,

        /// Whether files are data or context documents
        #[arg(long, value_enum, default_value_t = ExperienceFileKind::Data)]
        kind: ExperienceFileKind,
    },

    /// Remove a file from an experience by file ID or name
    RemoveFile {
        /// Experience UUID
        #[arg(value_name = "EXPERIENCE_ID")]
        experience_id: String,

        /// File UUID or filename
        #[arg(value_name = "FILE")]
        file: String,

        /// Disambiguate by kind when removing by filename
        #[arg(long, value_enum)]
        kind: Option<ExperienceFileKind>,
    },

    /// Pause background training for an experience
    Pause {
        #[arg(value_name = "EXPERIENCE_ID")]
        experience_id: String,
    },

    /// Resume training for an experience
    Resume {
        #[arg(value_name = "EXPERIENCE_ID")]
        experience_id: String,

        /// New cumulative usage cap to apply before resuming
        #[arg(long, value_name = "LIMIT", hide = true)]
        budget_cap: Option<String>,
    },

    /// Archive an experience (stops active training and live serving)
    Archive {
        #[arg(value_name = "EXPERIENCE_ID")]
        experience_id: String,
    },

    /// Restore an archived experience
    Unarchive {
        #[arg(value_name = "EXPERIENCE_ID")]
        experience_id: String,
    },

    /// Start live serving for an experience's winning model
    Serve {
        #[arg(value_name = "EXPERIENCE_ID")]
        experience_id: String,
    },

    /// Stop live serving for an experience
    StopServing {
        #[arg(value_name = "EXPERIENCE_ID")]
        experience_id: String,
    },

    /// Update experience settings (auto-serve, auto-resume, budget cap, idle sleep)
    State {
        #[arg(value_name = "EXPERIENCE_ID")]
        experience_id: String,

        /// Optional lifecycle action
        #[arg(long, value_parser = ["pause", "resume", "archive", "unarchive", "serve", "stop_serving"])]
        action: Option<String>,

        /// Toggle automatic serving of winning models (true or false)
        #[arg(long, value_name = "BOOL")]
        auto_serve: Option<bool>,

        /// Toggle automatic resume on updates (true or false)
        #[arg(long, value_name = "BOOL")]
        auto_resume: Option<bool>,

        /// Cumulative usage cap
        #[arg(
            long,
            value_name = "LIMIT",
            conflicts_with = "clear_budget_cap",
            hide = true
        )]
        budget_cap: Option<String>,

        /// Remove the cumulative usage cap
        #[arg(long, hide = true)]
        clear_budget_cap: bool,

        /// Per-round usage slice
        #[arg(long, value_name = "LIMIT", hide = true)]
        run_budget: Option<String>,

        /// Hours of inactivity before a live model auto-sleeps (1..8760)
        #[arg(long, value_name = "HOURS", conflicts_with = "disable_idle_sleep", value_parser = clap::value_parser!(u64).range(1..=8760))]
        idle_sleep_hours: Option<u64>,

        /// Disable idle auto-sleep
        #[arg(long)]
        disable_idle_sleep: bool,
    },

    /// Ask a live experience for a structured answer
    Decide {
        #[arg(value_name = "EXPERIENCE_ID")]
        experience_id: String,

        /// The state, as JSON, as @FILE, or - to read it from standard input
        #[arg(long, value_name = "JSON")]
        state: String,

        /// What your current system did in this state, to compare with the answer
        #[arg(long, value_name = "JSON")]
        taken: Option<String>,

        /// How much compute effort to spend: fast, standard (default), or deep
        #[arg(long, value_parser = ["fast", "standard", "deep"])]
        effort: Option<String>,

        /// Session id for work that spans several steps (1..64 chars)
        #[arg(long, visible_alias = "session", value_name = "ID")]
        session_id: Option<String>,

        /// Reset session state for --session-id before deciding
        #[arg(long)]
        reset_session: bool,

        /// Multi-step feedback as JSON, @FILE, or - for standard input
        #[arg(long, value_name = "JSON")]
        feedback: Option<String>,
    },

    /// Ask an experience's live model a question in plain language
    Ask {
        #[arg(value_name = "EXPERIENCE_ID")]
        experience_id: String,

        /// The question
        question: String,
    },

    /// Import traces or a Hugging Face dataset into an experience or a local JSONL file
    ///
    /// Provider credentials stay on this machine and are never sent to Spine.
    /// Trace imports omit raw input/output prose by default for privacy; pass
    /// --include-io to keep it.
    #[command(subcommand)]
    Import(Box<ExperienceImportCommand>),
}

#[derive(Debug, Subcommand)]
pub enum ExperienceImportCommand {
    /// Import traces, child spans and scores from a Langfuse project
    #[command(group(ArgGroup::new("destination").required(true).multiple(true).args(["experience_id", "output"])))]
    Langfuse {
        /// Experience to upload the imported files to (optional when -o is given)
        #[arg(value_name = "EXPERIENCE_ID")]
        experience_id: Option<String>,

        /// Write the normalized JSONL to a local file
        #[arg(short = 'o', long, value_name = "PATH")]
        output: Option<PathBuf>,

        /// File name to use in data/ when uploading (default: langfuse_traces.jsonl)
        #[arg(long, value_name = "FILENAME")]
        name: Option<String>,

        /// Skip uploading the generated Markdown schema summary as context
        #[arg(long)]
        no_summary: bool,

        /// Langfuse host URL (default: LANGFUSE_HOST or https://cloud.langfuse.com)
        #[arg(long, value_name = "URL")]
        host: Option<String>,

        /// Langfuse public key (default: LANGFUSE_PUBLIC_KEY)
        #[arg(long, value_name = "KEY")]
        public_key: Option<String>,

        /// Langfuse secret key (default: LANGFUSE_SECRET_KEY)
        #[arg(long, value_name = "KEY")]
        secret_key: Option<String>,

        /// Only traces with this tag (repeatable)
        #[arg(long, value_name = "TAG")]
        tag: Vec<String>,

        /// Only traces from this environment
        #[arg(long, value_name = "ENV")]
        environment: Option<String>,

        /// Only traces with this trace name
        #[arg(long, value_name = "NAME")]
        trace_name: Option<String>,

        /// Only traces for this user ID
        #[arg(long, value_name = "ID")]
        user_id: Option<String>,

        /// Only traces for this session ID
        #[arg(long, value_name = "ID")]
        session_id: Option<String>,

        /// Only traces at or after this UTC date or RFC 3339 timestamp
        #[arg(long, value_name = "TIME")]
        from: Option<String>,

        /// Only traces before this UTC date or RFC 3339 timestamp
        #[arg(long, value_name = "TIME")]
        to: Option<String>,

        /// Keep traces whose named score is at least VALUE, as KEY=NUMBER (repeatable)
        #[arg(long, value_name = "KEY=VALUE")]
        min_score: Vec<String>,

        /// Keep only traces that have at least one score
        #[arg(long)]
        only_scored: bool,

        /// Maximum number of traces to import (1 to 10000)
        #[arg(long, default_value_t = 200, value_name = "N")]
        limit: usize,

        /// Include raw trace input, output and correction payloads (omitted by default)
        #[arg(long)]
        include_io: bool,

        /// Skip fetching per-trace observations and scores detail
        #[arg(long)]
        no_observations: bool,
    },

    /// Import root runs, child spans and feedback from a LangSmith project
    #[command(group(ArgGroup::new("destination").required(true).multiple(true).args(["experience_id", "output"])))]
    Langsmith {
        /// Experience to upload the imported files to (optional when -o is given)
        #[arg(value_name = "EXPERIENCE_ID")]
        experience_id: Option<String>,

        /// Write the normalized JSONL to a local file
        #[arg(short = 'o', long, value_name = "PATH")]
        output: Option<PathBuf>,

        /// File name to use in data/ when uploading (default: langsmith_runs.jsonl)
        #[arg(long, value_name = "FILENAME")]
        name: Option<String>,

        /// Skip uploading the generated Markdown schema summary as context
        #[arg(long)]
        no_summary: bool,

        /// LangSmith API endpoint (default: LANGSMITH_ENDPOINT or https://api.smith.langchain.com)
        #[arg(long, value_name = "URL")]
        host: Option<String>,

        /// LangSmith API key (default: LANGSMITH_API_KEY)
        #[arg(long, value_name = "KEY")]
        api_key: Option<String>,

        /// LangSmith tracing project name or UUID
        #[arg(long, value_name = "PROJECT")]
        project: Option<String>,

        /// Only runs with this tag (repeatable)
        #[arg(long, value_name = "TAG")]
        tag: Vec<String>,

        /// LangSmith filter expression passed to /api/v1/runs/query
        #[arg(long, value_name = "EXPR")]
        filter: Option<String>,

        /// Only runs at or after this UTC date or RFC 3339 timestamp
        #[arg(long, value_name = "TIME")]
        from: Option<String>,

        /// Only runs before this UTC date or RFC 3339 timestamp
        #[arg(long, value_name = "TIME")]
        to: Option<String>,

        /// Keep runs whose feedback score is at least VALUE, as KEY=NUMBER (repeatable)
        #[arg(long, value_name = "KEY=VALUE")]
        min_score: Vec<String>,

        /// Keep only runs that have at least one feedback score
        #[arg(long)]
        only_scored: bool,

        /// Maximum number of root runs to import (1 to 10000)
        #[arg(long, default_value_t = 200, value_name = "N")]
        limit: usize,

        /// Include raw run inputs, outputs and corrections (omitted by default)
        #[arg(long)]
        include_io: bool,

        /// Skip fetching child spans for each root run
        #[arg(long)]
        no_children: bool,
    },

    /// Import rows from a Hugging Face Hub dataset
    #[command(
        visible_alias = "huggingface",
        group(ArgGroup::new("destination").required(true).multiple(true).args(["experience_id", "output"]))
    )]
    Hf {
        /// Hugging Face dataset identifier, for example gradiated/yoda
        #[arg(value_name = "DATASET")]
        dataset: String,

        /// Experience to upload the imported files to (optional when -o is given)
        #[arg(value_name = "EXPERIENCE_ID")]
        experience_id: Option<String>,

        /// Write the imported JSONL to a local file
        #[arg(short = 'o', long, value_name = "PATH")]
        output: Option<PathBuf>,

        /// File name to use in data/ when uploading
        #[arg(long, value_name = "FILENAME")]
        name: Option<String>,

        /// Skip uploading the generated Markdown dataset summary as context
        #[arg(long)]
        no_summary: bool,

        /// Dataset configuration or subset name (auto-detected if omitted)
        #[arg(long, value_name = "CONFIG")]
        config: Option<String>,

        /// Dataset split (default: train, or the first available split)
        #[arg(long, value_name = "SPLIT")]
        split: Option<String>,

        /// Starting row offset (0-based)
        #[arg(long, default_value_t = 0, value_name = "N")]
        offset: usize,

        /// Maximum number of rows to import (1 to 50000)
        #[arg(long, default_value_t = 1000, value_name = "N")]
        limit: usize,

        /// Datasets Server URL (default: HF_DATASETS_SERVER_URL or https://datasets-server.huggingface.co)
        #[arg(long, value_name = "URL")]
        host: Option<String>,

        /// Hugging Face access token for private or gated datasets (default: HF_TOKEN)
        #[arg(long, value_name = "TOKEN")]
        token: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum AuthCommand {
    /// Initiate the authentication flow to store credentials for the Spine SDK
    ///
    /// Prints the web console page that creates an API key named after this
    /// machine, asks for the key (the input is hidden), checks it with the
    /// server and stores it as the default credential. A stored key that is no
    /// longer accepted is replaced. Pass --add to add another organization's
    /// API key without logging out first.
    Login {
        /// Add another organization's API key without logging out of existing keys
        #[arg(long)]
        add: bool,
    },

    /// List stored API key credentials on this machine
    List,

    /// Switch the active default stored credential
    Switch {
        /// Key ID, key name, organization ID, or organization name (case-insensitive)
        selector: String,
    },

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
pub enum OrgCommand {
    /// Show the active organization, type, role, and member count
    Info,

    /// List organizations you belong to and pending invitations
    List,

    /// List members (and pending invitations for owners/admins) of the active organization
    Members,

    /// Invite a teammate to the active organization
    Invite {
        /// Email address to invite
        email: String,

        /// Role to assign (member or admin; only owners can invite admins)
        #[arg(long, default_value = "member", value_parser = ["member", "admin"])]
        role: String,
    },

    /// Revoke a pending invitation by ID
    RevokeInvite {
        /// Invitation ID
        invite_id: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum BillingCommand {
    /// Show the prepaid balance
    Balance,

    /// Show active billing plans
    Prices,

    /// Show hourly usage and its cost for a time window
    ///
    /// STARTING_ON (inclusive) and ENDING_BEFORE (exclusive) are RFC 3339
    /// timestamps on UTC hour boundaries, for example 2026-12-01T00:00:00Z,
    /// at most 14 days apart. A plain date such as 2026-12-01 means midnight
    /// UTC. There is one row per hour, usage type, base model, session and
    /// user. The table shows the main columns and a total; JSON and CSV carry
    /// the sanitized fields. There are no filter options: export the window
    /// and filter the CSV or JSON.
    Usage {
        /// Start of the window (inclusive)
        starting_on: String,

        /// End of the window (exclusive)
        ending_before: String,

        /// Write the rows as CSV to PATH instead of a table or JSON ('-' for standard output)
        #[arg(long, value_name = "PATH")]
        csv: Option<String>,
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
}
