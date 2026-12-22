use std::ffi::OsString;
use std::path::PathBuf;

use anyhow::{anyhow, bail};

use crate::models::common::Id;
use crate::state::navigation::{CourseScope, Route};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    Version,
    Help,
    Mcp { config: Option<PathBuf> },
    Run(LaunchOptions),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchOptions {
    pub config: Option<PathBuf>,
    pub recover: bool,
    pub initial_route: Option<Route>,
    pub initial_course_scope: Option<CourseScope>,
}

/// Parse command-line arguments (excluding `argv[0]`) with zero external dependencies.
pub fn parse_args<I>(args: I) -> anyhow::Result<CliCommand>
where
    I: IntoIterator<Item = OsString>,
{
    let items: Vec<OsString> = args.into_iter().collect();
    let mut opts = LaunchOptions::default();
    let mut positionals: Vec<String> = Vec::new();
    let mut i = 0usize;

    while i < items.len() {
        let raw = &items[i];
        let s = raw.to_string_lossy();

        match s.as_ref() {
            "--version" | "-v" | "-V" => return Ok(CliCommand::Version),
            "--help" | "-h" => return Ok(CliCommand::Help),
            "--recover" | "-r" => {
                opts.recover = true;
                i += 1;
            }
            "--config" => {
                let next = items
                    .get(i + 1)
                    .ok_or_else(|| anyhow!("--config requires a file path"))?;
                if next.is_empty() {
                    bail!("--config path must not be empty");
                }
                opts.config = Some(PathBuf::from(next));
                i += 2;
            }
            val if val.starts_with("--config=") => {
                let path_part = &val["--config=".len()..];
                if path_part.is_empty() {
                    bail!("--config path must not be empty");
                }
                opts.config = Some(PathBuf::from(path_part));
                i += 1;
            }
            flag if flag.starts_with('-') => {
                bail!("unknown flag `{flag}` (run with --help for usage)");
            }
            pos => {
                positionals.push(pos.to_owned());
                i += 1;
            }
        }
    }

    if positionals.first().is_some_and(|cmd| cmd == "mcp") {
        if opts.recover {
            bail!("--recover cannot be combined with mcp");
        }
        ensure_len(&positionals, 1, "usage: canvas-tui mcp [--config <PATH>]")?;
        return Ok(CliCommand::Mcp {
            config: opts.config,
        });
    }

    if !positionals.is_empty() {
        if opts.recover {
            bail!("--recover cannot be combined with a route subcommand");
        }
        let (route, scope) = parse_subcommand(&positionals)?;
        opts.initial_route = Some(route);
        opts.initial_course_scope = scope;
    }

    Ok(CliCommand::Run(opts))
}

fn parse_subcommand(args: &[String]) -> anyhow::Result<(Route, Option<CourseScope>)> {
    let cmd = args[0].as_str();
    match cmd {
        "dashboard" => {
            if args.len() != 1 {
                bail!("usage: canvas-tui dashboard");
            }
            Ok((Route::Dashboard, None))
        }
        "courses" => {
            let scope = match args.get(1).map(String::as_str) {
                None => None,
                Some("present") => Some(CourseScope::Present),
                Some("future") => Some(CourseScope::Future),
                Some("past") => Some(CourseScope::Past),
                Some(other) => {
                    bail!("unknown courses scope `{other}` (expected present, future, or past)")
                }
            };
            if args.len() > 2 {
                bail!("usage: canvas-tui courses [present|future|past]");
            }
            Ok((Route::Courses, scope))
        }
        "course" => {
            let course = parse_id_arg(args, 1, "usage: canvas-tui course <course_id>")?;
            ensure_len(args, 2, "usage: canvas-tui course <course_id>")?;
            Ok((Route::CourseHome { course }, None))
        }
        "modules" => {
            let course = parse_id_arg(args, 1, "usage: canvas-tui modules <course_id>")?;
            ensure_len(args, 2, "usage: canvas-tui modules <course_id>")?;
            Ok((Route::Modules { course }, None))
        }
        "grades" => {
            let course = parse_id_arg(args, 1, "usage: canvas-tui grades <course_id>")?;
            ensure_len(args, 2, "usage: canvas-tui grades <course_id>")?;
            Ok((Route::Grades { course }, None))
        }
        "files" => {
            let course = parse_id_arg(args, 1, "usage: canvas-tui files <course_id>")?;
            ensure_len(args, 2, "usage: canvas-tui files <course_id>")?;
            Ok((
                Route::Files {
                    course,
                    folder: None,
                },
                None,
            ))
        }
        "assignment" => {
            let course = parse_id_arg(
                args,
                1,
                "usage: canvas-tui assignment <course_id> <assignment_id>",
            )?;
            let assignment = parse_id_arg(
                args,
                2,
                "usage: canvas-tui assignment <course_id> <assignment_id>",
            )?;
            ensure_len(
                args,
                3,
                "usage: canvas-tui assignment <course_id> <assignment_id>",
            )?;
            Ok((Route::Assignment { course, assignment }, None))
        }
        other => bail!("unknown subcommand `{other}` (run with --help for usage)"),
    }
}

fn parse_id_arg(args: &[String], index: usize, usage: &str) -> anyhow::Result<Id> {
    let raw = args.get(index).ok_or_else(|| anyhow!("{usage}"))?;
    let val = raw
        .parse::<u64>()
        .map_err(|_| anyhow!("invalid numeric ID `{raw}` ({usage})"))?;
    Ok(Id(val))
}

fn ensure_len(args: &[String], expected: usize, usage: &str) -> anyhow::Result<()> {
    if args.len() != expected {
        bail!("{usage}");
    }
    Ok(())
}

pub fn version_string() -> String {
    format!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"))
}

pub fn help_text() -> String {
    format!(
        "{name} {ver} — minimal-RAM read-only Canvas LMS TUI

USAGE:
  {name} [OPTIONS] [SUBCOMMAND]

OPTIONS:
  -h, --help             Print this help text and exit
  -v, -V, --version      Print version and exit
  -r, --recover          Restore open tabs from the last saved session
      --config <PATH>    Use an explicit config.toml path (overrides CANVAS_CONFIG)

SUBCOMMANDS:
  dashboard                           Open on Dashboard (default)
  courses [present|future|past]       Open on Courses list
  course <course_id>                  Open on Course Home
  modules <course_id>                 Open on Course Modules
  grades <course_id>                  Open on Course Grades / What-If calculator
  files <course_id>                   Open on Course Files
  assignment <course_id> <asgn_id>    Open on an Assignment
  mcp                                 {mcp_description}

CONFIG:
  ~/.config/canvas-tui/config.toml (or CANVAS_CONFIG / CANVAS_BASE_URL / CANVAS_TOKEN)
  See docs/getting-started.md for setup instructions.
",
        name = env!("CARGO_PKG_NAME"),
        ver = env!("CARGO_PKG_VERSION"),
        mcp_description = if cfg!(feature = "mcp") {
            "Serve read-only MCP tools over standard input and output"
        } else {
            "Serve read-only MCP tools (disabled in this build)"
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn version_and_help_flags() {
        for flag in ["--version", "-v", "-V"] {
            assert_eq!(parse_args(args(&[flag])).unwrap(), CliCommand::Version);
        }
        for flag in ["--help", "-h"] {
            assert_eq!(parse_args(args(&[flag])).unwrap(), CliCommand::Help);
        }
        assert!(version_string().starts_with("canvas-tui "));
    }

    #[test]
    fn config_and_recover_flags() {
        let cmd = parse_args(args(&["--config", "/tmp/my.toml", "--recover"])).unwrap();
        assert_eq!(
            cmd,
            CliCommand::Run(LaunchOptions {
                config: Some(PathBuf::from("/tmp/my.toml")),
                recover: true,
                initial_route: None,
                initial_course_scope: None,
            })
        );

        let eq = parse_args(args(&["--config=/tmp/eq.toml", "-r"])).unwrap();
        assert!(matches!(
            eq,
            CliCommand::Run(LaunchOptions {
                config: Some(_),
                recover: true,
                ..
            })
        ));
    }

    #[test]
    fn route_subcommands_parse_cleanly() {
        assert_eq!(
            parse_args(args(&["courses", "future"])).unwrap(),
            CliCommand::Run(LaunchOptions {
                initial_route: Some(Route::Courses),
                initial_course_scope: Some(CourseScope::Future),
                ..Default::default()
            })
        );
        assert_eq!(
            parse_args(args(&["course", "101"])).unwrap(),
            CliCommand::Run(LaunchOptions {
                initial_route: Some(Route::CourseHome { course: Id(101) }),
                ..Default::default()
            })
        );
        assert_eq!(
            parse_args(args(&["modules", "101"])).unwrap(),
            CliCommand::Run(LaunchOptions {
                initial_route: Some(Route::Modules { course: Id(101) }),
                ..Default::default()
            })
        );
        assert_eq!(
            parse_args(args(&["grades", "101"])).unwrap(),
            CliCommand::Run(LaunchOptions {
                initial_route: Some(Route::Grades { course: Id(101) }),
                ..Default::default()
            })
        );
        assert_eq!(
            parse_args(args(&["files", "101"])).unwrap(),
            CliCommand::Run(LaunchOptions {
                initial_route: Some(Route::Files {
                    course: Id(101),
                    folder: None,
                }),
                ..Default::default()
            })
        );
        assert_eq!(
            parse_args(args(&["assignment", "101", "202"])).unwrap(),
            CliCommand::Run(LaunchOptions {
                initial_route: Some(Route::Assignment {
                    course: Id(101),
                    assignment: Id(202),
                }),
                ..Default::default()
            })
        );
    }

    #[test]
    fn rejects_invalid_flags_conflicts_and_bad_ids() {
        assert!(parse_args(args(&["--nope"])).is_err());
        assert!(parse_args(args(&["--config"])).is_err());
        assert!(parse_args(args(&["--recover", "courses"])).is_err());
        assert!(parse_args(args(&["courses", "invalid"])).is_err());
        assert!(parse_args(args(&["course", "abc"])).is_err());
        assert!(parse_args(args(&["assignment", "101"])).is_err());
    }

    #[test]
    fn mcp_parses_config_without_a_terminal_route() {
        assert_eq!(
            parse_args(args(&["mcp"])).unwrap(),
            CliCommand::Mcp { config: None }
        );
        for input in [
            ["mcp", "--config", "my.toml"],
            ["--config", "my.toml", "mcp"],
        ] {
            assert_eq!(
                parse_args(args(&input)).unwrap(),
                CliCommand::Mcp {
                    config: Some(PathBuf::from("my.toml")),
                }
            );
        }
        assert!(parse_args(args(&["mcp", "--recover"])).is_err());
        assert!(parse_args(args(&["mcp", "dashboard"])).is_err());
    }
}
