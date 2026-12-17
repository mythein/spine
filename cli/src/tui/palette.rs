//! The slash commands: what each is called, what it takes and what it does.

/// What a command does when it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Run `spine` with these arguments, then whatever was typed after the command.
    Spine(&'static [&'static str]),
    /// Follow a run with a live progress bar until it ends.
    Watch,
    /// Open the interactive GitHub organization and repository manager.
    Github,
    /// Open a page of the console or the docs in the browser.
    Open(Page),
    Login,
    Logout,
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
    /// What it takes, as `<run-id>`; empty when it takes nothing.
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

/// In the order the list shows them: the everyday ones first.
pub const COMMANDS: &[Command] = &[
    command(
        "tasks",
        "",
        "List your tasks",
        Action::Spine(&["task", "list"]),
        true,
    ),
    command(
        "task",
        "<task-id>",
        "Show a task and its files",
        Action::Spine(&["task", "info"]),
        true,
    ),
    command(
        "worlds",
        "",
        "List available catalog worlds",
        Action::Spine(&["task", "worlds"]),
        true,
    ),
    command(
        "runs",
        "",
        "List training runs and how far each is",
        Action::Spine(&["run", "list"]),
        true,
    ),
    command(
        "run",
        "<run-id>",
        "Show a run and its result",
        Action::Spine(&["run", "info"]),
        true,
    ),
    command(
        "watch",
        "<run-id>",
        "Follow a run until it ends",
        Action::Watch,
        true,
    ),
    command(
        "models",
        "",
        "List the models your runs trained",
        Action::Spine(&["model", "list"]),
        true,
    ),
    command(
        "model",
        "<model-id>",
        "Show a model and how it was trained",
        Action::Spine(&["model", "info"]),
        true,
    ),
    command(
        "import-langfuse",
        "<task-id>",
        "Import Langfuse traces, spans and scores into a task",
        Action::Spine(&["task", "import", "langfuse"]),
        true,
    ),
    command(
        "import-langsmith",
        "<task-id>",
        "Import LangSmith runs, spans and feedback into a task",
        Action::Spine(&["task", "import", "langsmith"]),
        true,
    ),
    command(
        "import-hf",
        "<dataset> <task-id>",
        "Import a Hugging Face dataset split into a task",
        Action::Spine(&["task", "import", "hf"]),
        true,
    ),
    command(
        "github",
        "",
        "Connect GitHub, switch orgs and select repositories",
        Action::Github,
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
        "<from> <to>",
        "Show GPU usage between two dates, 14 days at most",
        Action::Spine(&["billing", "usage"]),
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

/// Split a line the way a shell would, for quotes only: `task create --name "Order dispatch"`.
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
        let names: Vec<&str> = matching("mo").iter().map(|c| c.name).collect();
        assert_eq!(&names[..2], &["models", "model"]);
        assert!(matching("").len() == COMMANDS.len());
        assert!(matching("zzz").is_empty());
        // A word of the description finds it too.
        assert!(matching("browser").iter().any(|c| c.name == "docs"));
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
            split(r#"task create --name "Order dispatch" --goal 'x y'"#).unwrap(),
            [
                "task",
                "create",
                "--name",
                "Order dispatch",
                "--goal",
                "x y"
            ]
        );
        assert_eq!(split(r#"a "" b"#).unwrap(), ["a", "", "b"]);
        assert_eq!(split(r#"say \"hi\""#).unwrap(), ["say", "\"hi\""]);
        assert_eq!(split("  spaced   out  ").unwrap(), ["spaced", "out"]);
        assert!(split("\"open").is_err());
    }
}
