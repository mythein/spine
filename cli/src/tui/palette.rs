//! The slash commands: what each is called, what it takes and what it does.

/// What a command does when it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Run `spine` with these arguments, then whatever was typed after the command.
    Spine(&'static [&'static str]),
    /// Open the interactive Projects -> Experiences workspace.
    Workspace,
    /// Open the interactive Token Usage dashboard.
    Usage,
    /// Follow an experience or run with a plain-language status view until it settles.
    Watch,
    /// Open a page of the console or the docs in the browser.
    Open(Page),
    Login,
    Logout,
    Switch,
    Update,
    Clear,
    Help,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Console,
    Docs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command {
    pub name: &'static str,
    /// What it takes, as `<experience-id>`; empty when it takes nothing.
    pub args: &'static str,
    pub about: &'static str,
    pub action: Action,
    /// Whether it needs a signed-in credential.
    pub signed_in: bool,
}

const fn command(
    name: &'static str,
    args: &'static str,
    about: &'static str,
    action: Action,
    signed_in: bool,
) -> Command {
    Command {
        name,
        args,
        about,
        action,
        signed_in,
    }
}

/// In the order the list shows them: Projects and Experiences first.
pub const COMMANDS: &[Command] = &[
    command(
        "workspace",
        "",
        "Open the projects and experiences workspace",
        Action::Workspace,
        true,
    ),
    command(
        "projects",
        "",
        "List your projects",
        Action::Spine(&["project", "list"]),
        true,
    ),
    command(
        "project",
        "<project-id>",
        "Show a project and its experiences",
        Action::Spine(&["project", "info"]),
        true,
    ),
    command(
        "experiences",
        "",
        "List your experiences",
        Action::Spine(&["experience", "list"]),
        true,
    ),
    command(
        "experience",
        "<experience-id>",
        "Show an experience's plain-language status",
        Action::Spine(&["experience", "status"]),
        true,
    ),
    command(
        "watch",
        "<id>",
        "Follow an experience until it settles",
        Action::Watch,
        true,
    ),
    command(
        "import-langfuse",
        "<experience-id>",
        "Import Langfuse traces, spans and scores into an experience",
        Action::Spine(&["experience", "import", "langfuse"]),
        true,
    ),
    command(
        "import-langsmith",
        "<experience-id>",
        "Import LangSmith runs, spans and feedback into an experience",
        Action::Spine(&["experience", "import", "langsmith"]),
        true,
    ),
    command(
        "import-hf",
        "<dataset> <experience-id>",
        "Import a Hugging Face dataset split into an experience",
        Action::Spine(&["experience", "import", "hf"]),
        true,
    ),
    command(
        "balance",
        "",
        "Show the prepaid balance",
        Action::Spine(&["billing", "balance"]),
        true,
    ),
    command(
        "prices",
        "",
        "Show the price of each GPU type per hour",
        Action::Spine(&["billing", "prices"]),
        true,
    ),
    command(
        "usage",
        "[--days 14]",
        "Show daily, weekly, all-time, and serving token usage",
        Action::Usage,
        true,
    ),
    command(
        "org",
        "",
        "Show organizations and pending invitations",
        Action::Spine(&["org", "list"]),
        true,
    ),
    command(
        "members",
        "",
        "List teammates in the active organization",
        Action::Spine(&["org", "members"]),
        true,
    ),
    command(
        "switch",
        "[org]",
        "Switch active stored organization credential",
        Action::Switch,
        true,
    ),
    command(
        "whoami",
        "",
        "Show the user and organization signed in",
        Action::Spine(&["auth", "whoami"]),
        true,
    ),
    command(
        "status",
        "",
        "Check the credential and access to Spine",
        Action::Spine(&["auth", "status"]),
        false,
    ),
    command(
        "console",
        "",
        "Open the web console in the browser",
        Action::Open(Page::Console),
        false,
    ),
    command(
        "docs",
        "",
        "Open the Spine docs in the browser",
        Action::Open(Page::Docs),
        false,
    ),
    command("login", "", "Sign in with an API key", Action::Login, false),
    command(
        "logout",
        "",
        "Remove this machine's credential",
        Action::Logout,
        true,
    ),
    command(
        "update",
        "[--check]",
        "Check for and install spine updates",
        Action::Update,
        false,
    ),
    command("clear", "", "Clear the screen", Action::Clear, false),
    command(
        "help",
        "",
        "Show the commands and the keys",
        Action::Help,
        false,
    ),
    command("quit", "", "Quit", Action::Quit, false),
];

pub fn find(name: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|command| command.name == name)
}

/// The commands for what is typed after `/`: those whose name starts with it, then those
/// whose name or description contains it elsewhere. Nothing typed lists them all.
pub fn matching(typed: &str) -> Vec<&'static Command> {
    let typed = typed.trim().to_ascii_lowercase();
    if typed.is_empty() {
        return COMMANDS.iter().collect();
    }
    let mut first: Vec<&Command> = COMMANDS
        .iter()
        .filter(|c| c.name.starts_with(&typed))
        .collect();
    let rest = COMMANDS.iter().filter(|c| {
        !c.name.starts_with(&typed)
            && (c.name.contains(&typed) || c.about.to_ascii_lowercase().contains(&typed))
    });
    first.extend(rest);
    first
}

/// Split a line the way a shell would, for quotes only: `project create --name "Order dispatch"`.
pub fn split(line: &str) -> Result<Vec<String>, &'static str> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') => match chars.next() {
                Some(next) => word.push(next),
                None => return Err("The line ends in the middle of an escape"),
            },
            (Some(_), c) => word.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                started = true;
            }
            (None, '\\') => match chars.next() {
                Some(next) => {
                    word.push(next);
                    started = true;
                }
                None => return Err("The line ends in the middle of an escape"),
            },
            (None, c) if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            (None, c) => {
                word.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return Err("A quote is not closed");
    }
    if started {
        words.push(word);
    }
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prefix_comes_before_a_match_elsewhere() {
        let names: Vec<&str> = matching("exp").iter().map(|c| c.name).collect();
        assert_eq!(&names[..2], &["experiences", "experience"]);
        assert!(matching("").len() == COMMANDS.len());
        assert!(matching("zzz").is_empty());
        // A word of the description finds it too.
        assert!(matching("browser").iter().any(|c| c.name == "docs"));
        // Removed commands are absent.
        for removed in [
            "worlds", "github", "tasks", "task", "runs", "run", "models", "model",
        ] {
            assert!(find(removed).is_none(), "expected /{removed} removed");
        }
    }

    #[test]
    fn every_name_is_unique_and_found() {
        for command in COMMANDS {
            assert_eq!(find(command.name), Some(command));
            assert_eq!(
                COMMANDS.iter().filter(|c| c.name == command.name).count(),
                1
            );
        }
    }

    #[test]
    fn every_command_runs_a_command_spine_has() {
        use clap::Parser;
        for command in COMMANDS {
            let Action::Spine(base) = command.action else {
                continue;
            };
            let mut args = vec!["spine".to_string()];
            args.extend(base.iter().map(|w| w.to_string()));
            // A stand-in for each argument it takes.
            args.extend(
                command
                    .args
                    .split_whitespace()
                    .map(|_| "2026-12-01".to_string()),
            );
            if let Err(error) = crate::cli::Cli::try_parse_from(&args) {
                panic!(
                    "/{} runs `{}`, which spine refuses: {error}",
                    command.name,
                    args[1..].join(" ")
                );
            }
        }
    }

    #[test]
    fn quotes_keep_words_together() {
        assert_eq!(
            split(r#"project create --name "Order dispatch" --summary 'x y'"#).unwrap(),
            [
                "project",
                "create",
                "--name",
                "Order dispatch",
                "--summary",
                "x y"
            ]
        );
        assert_eq!(split(r#"a "" b"#).unwrap(), ["a", "", "b"]);
        assert_eq!(split(r#"say \"hi\""#).unwrap(), ["say", "\"hi\""]);
        assert_eq!(split("  spaced   out  ").unwrap(), ["spaced", "out"]);
        assert!(split("\"open").is_err());
    }
}
