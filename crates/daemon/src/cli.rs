//! Argument parsing for `flake-updater`, per the Command line contract.

use clap::{Parser, Subcommand};

fn keep_value_parser() -> clap::builder::RangedI64ValueParser<u32> {
    clap::value_parser!(u32).range(2..=99)
}

#[derive(Debug, Parser)]
#[command(name = "flake-updater", disable_help_subcommand = true)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand, PartialEq, Eq)]
pub enum Command {
    /// Run the daemon.
    Daemon,
    /// View the current status.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Stream status changes as JSON lines. Survives daemon restarts.
    Watch {
        #[arg(long, required = true)]
        json: bool,
    },
    /// Send any action ID to the daemon.
    Invoke {
        action: String,
    },
    Check,
    Update {
        #[arg(long, value_parser = keep_value_parser())]
        clean: Option<u32>,
    },
    Show,
    Test,
    Switch,
    /// Install the finished, reviewed build.
    Install {
        #[arg(long = "at-boot")]
        at_boot: bool,
    },
    /// Read the last 50 finished updates, switches and roll backs.
    History {
        #[arg(long)]
        json: bool,
    },
    Clean {
        #[arg(long, value_parser = keep_value_parser())]
        keep: Option<u32>,
    },
    /// Without a path: `invoke setup`. With one: `Choose`.
    Setup {
        #[arg(long)]
        configuration: Option<String>,
        path: Option<String>,
    },
    #[command(hide = true, name = "internal-home")]
    InternalHome {
        #[command(subcommand)]
        command: InternalHomeCommand,
    },
}

#[derive(Debug, Subcommand, PartialEq, Eq)]
pub enum InternalHomeCommand {
    Activate {
        operation_id: String,
        generation: String,
    },
    RollBack {
        operation_id: String,
        failed_operation_id: String,
    },
    Clean {
        operation_id: String,
        #[arg(value_parser = keep_value_parser())]
        keep: u32,
    },
}

/// `~/` is passed on untouched (the daemon expands it next to the folder or
/// remote it already knows). Any other relative path is resolved against
/// the CLI's own working directory, because the daemon cannot see it.
pub fn resolve_setup_path(path: &str) -> String {
    if path == "~" || path.starts_with("~/") {
        return path.to_string();
    }
    let candidate = std::path::Path::new(path);
    if candidate.is_absolute() {
        return path.to_string();
    }
    match std::env::current_dir() {
        Ok(cwd) => cwd.join(candidate).to_string_lossy().into_owned(),
        Err(_) => path.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Command {
        let mut full = vec!["flake-updater"];
        full.extend_from_slice(args);
        Cli::try_parse_from(full).unwrap().command
    }

    #[test]
    fn setup_without_a_path_has_no_path_or_configuration() {
        assert_eq!(
            parse(&["setup"]),
            Command::Setup {
                configuration: None,
                path: None
            }
        );
    }

    #[test]
    fn setup_with_a_path_and_configuration() {
        assert_eq!(
            parse(&["setup", "--configuration", "my-host", "/etc/nixos"]),
            Command::Setup {
                configuration: Some("my-host".to_string()),
                path: Some("/etc/nixos".to_string())
            }
        );
    }

    #[test]
    fn setup_path_may_start_with_a_dash_after_the_separator() {
        assert_eq!(
            parse(&["setup", "--", "-weird"]),
            Command::Setup {
                configuration: None,
                path: Some("-weird".to_string())
            }
        );
    }

    #[test]
    fn status_json_flag_is_optional() {
        assert_eq!(parse(&["status"]), Command::Status { json: false });
        assert_eq!(parse(&["status", "--json"]), Command::Status { json: true });
    }

    #[test]
    fn watch_requires_the_json_flag() {
        assert!(Cli::try_parse_from(["flake-updater", "watch"]).is_err());
        assert_eq!(parse(&["watch", "--json"]), Command::Watch { json: true });
    }

    #[test]
    fn test_and_switch_parse() {
        assert_eq!(parse(&["test"]), Command::Test);
        assert_eq!(parse(&["switch"]), Command::Switch);
    }

    #[test]
    fn install_parses_with_and_without_at_boot() {
        assert_eq!(parse(&["install"]), Command::Install { at_boot: false });
        assert_eq!(
            parse(&["install", "--at-boot"]),
            Command::Install { at_boot: true }
        );
    }

    #[test]
    fn history_json_flag_is_optional() {
        assert_eq!(parse(&["history"]), Command::History { json: false });
        assert_eq!(
            parse(&["history", "--json"]),
            Command::History { json: true }
        );
    }

    #[test]
    fn update_accepts_an_optional_clean_count() {
        assert_eq!(parse(&["update"]), Command::Update { clean: None });
        assert_eq!(
            parse(&["update", "--clean", "5"]),
            Command::Update { clean: Some(5) }
        );
    }

    #[test]
    fn clean_count_outside_2_to_99_is_a_usage_error() {
        assert!(Cli::try_parse_from(["flake-updater", "update", "--clean", "1"]).is_err());
        assert!(Cli::try_parse_from(["flake-updater", "update", "--clean", "100"]).is_err());
        assert!(Cli::try_parse_from(["flake-updater", "clean", "--keep", "1"]).is_err());
    }

    #[test]
    fn internal_home_is_hidden_but_still_parses() {
        assert_eq!(
            parse(&[
                "internal-home",
                "activate",
                "0123456789abcdef0123456789abcdef",
                "42"
            ]),
            Command::InternalHome {
                command: InternalHomeCommand::Activate {
                    operation_id: "0123456789abcdef0123456789abcdef".to_string(),
                    generation: "42".to_string(),
                }
            }
        );
        let help = Cli::command_for_update_in_tests();
        assert!(!help.to_string().contains("internal-home"));
    }

    // A tiny indirection so the hidden-subcommand check above does not depend
    // on clap's exact `Command` construction API staying the same shape.
    impl Cli {
        fn command_for_update_in_tests() -> clap::Command {
            <Cli as clap::CommandFactory>::command()
        }
    }

    #[test]
    fn resolve_setup_path_passes_tilde_through() {
        assert_eq!(resolve_setup_path("~/dotfiles"), "~/dotfiles");
        assert_eq!(resolve_setup_path("~"), "~");
    }

    #[test]
    fn resolve_setup_path_keeps_absolute_paths() {
        assert_eq!(resolve_setup_path("/etc/nixos"), "/etc/nixos");
    }

    #[test]
    fn resolve_setup_path_resolves_other_relative_paths() {
        let resolved = resolve_setup_path("dotfiles");
        assert!(std::path::Path::new(&resolved).is_absolute());
        assert!(resolved.ends_with("/dotfiles"));
    }
}
