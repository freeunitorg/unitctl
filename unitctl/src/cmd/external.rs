//! `unitctl NAME ...` for a NAME that unitctl does not know runs the program
//! `unitctl-NAME` from PATH, the way git and cargo do.  A project can so add
//! its own commands, and unitctl does not have to know the project.

use crate::unitctl::UnitCtl;
use crate::unitctl_error::UnitctlError;
use clap::CommandFactory;
use std::ffi::OsString;
use std::io::ErrorKind;
use std::os::unix::process::CommandExt;
use std::process::Command;
use unit_client_rs::control_socket_address::ControlSocket;

/// The control socket given with -s, for the program.
const SOCKET_VARIABLE: &str = "UNITCTL_CONTROL_SOCKET";
/// The path of this unitctl, so that the program can call the same one.
const SELF_VARIABLE: &str = "UNITCTL";

/// Returns only when the program could not be started: it takes the place of
/// this process, so its exit status and the signals sent to it are its own.
pub(crate) fn cmd(cli: &UnitCtl, words: &[OsString]) -> Result<(), UnitctlError> {
    let sockets = cli.control_socket_addresses.as_deref().unwrap_or_default();
    let (mut command, program) = command(words, sockets)?;
    let error = command.exec();
    Err(match error.kind() {
        ErrorKind::NotFound => UnitctlError::UnknownCommandError {
            usage: usage_error(words),
            program,
        },
        _ => UnitctlError::ExternalCommandError {
            message: format!("{}: {}", program, error),
        },
    })
}

/// What clap says to a command it does not know, with its tip when the word
/// is close to a command of unitctl.
fn usage_error(words: &[OsString]) -> String {
    let line = [OsString::from("unitctl"), words[0].clone()];
    // A command without the external one, which takes any word.
    let known = UnitCtl::command().get_subcommands().cloned().collect::<Vec<_>>();
    match clap::Command::new("unitctl")
        .subcommands(known)
        .try_get_matches_from(line)
    {
        Err(error) => error.to_string(),
        Ok(_) => String::new(),
    }
}

fn command(words: &[OsString], sockets: &[ControlSocket]) -> Result<(Command, String), UnitctlError> {
    let name = words.first().and_then(|word| word.to_str()).unwrap_or_default();
    // A slash would make a path of it, and PATH would not be searched.
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(UnitctlError::ExternalCommandError {
            message: format!("{:?} is not a command, see 'unitctl help'", name),
        });
    }
    let program = format!("unitctl-{}", name);
    let mut command = Command::new(&program);
    command.args(&words[1..]);
    pass_on(&mut command, &program, sockets)?;
    Ok((command, program))
}

/// What every program that extends unitctl gets in its environment.
pub(super) fn pass_on(command: &mut Command, program: &str, sockets: &[ControlSocket]) -> Result<(), UnitctlError> {
    match sockets {
        // unitctl itself does not read the variable, so an old value in the
        // environment must not look like the choice of this call.
        [] => command.env_remove(SOCKET_VARIABLE),
        [socket] => command.env(SOCKET_VARIABLE, socket.to_string()),
        _ => {
            return Err(UnitctlError::ExternalCommandError {
                message: format!(
                    "{} takes one control socket address, {} were given",
                    program,
                    sockets.len()
                ),
            })
        }
    };
    if let Ok(path) = std::env::current_exe() {
        command.env(SELF_VARIABLE, path);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unitctl::Commands;
    use clap::Parser;
    use std::ffi::OsStr;

    fn parsed(line: &[&str]) -> Result<(Command, String), UnitctlError> {
        let cli = UnitCtl::try_parse_from(line).unwrap();
        match &cli.command {
            Commands::External(words) => command(words, cli.control_socket_addresses.as_deref().unwrap_or_default()),
            other => panic!("parsed as {:?}", other),
        }
    }

    fn variable(command: &Command, name: &str) -> Option<Option<OsString>> {
        command
            .get_envs()
            .find(|(key, _)| *key == OsStr::new(name))
            .map(|(_, value)| value.map(OsStr::to_os_string))
    }

    #[test]
    fn an_unknown_command_becomes_a_program_with_its_own_options() {
        let (command, program) = parsed(&["unitctl", "plan", "up", "-s", "x", "--help"]).unwrap();
        assert_eq!(program, "unitctl-plan");
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["up", "-s", "x", "--help"]);
        assert_eq!(variable(&command, SOCKET_VARIABLE), Some(None));
    }

    #[test]
    fn the_socket_before_the_command_is_passed_on() {
        let (command, _) = parsed(&["unitctl", "-s", "unix:/run/a.sock", "plan", "up"]).unwrap();
        assert_eq!(
            variable(&command, SOCKET_VARIABLE),
            Some(Some(OsString::from("unix:/run/a.sock")))
        );
    }

    #[test]
    fn two_sockets_are_refused() {
        assert!(parsed(&["unitctl", "-s", "unix:/a", "-s", "unix:/b", "plan"]).is_err());
    }

    #[test]
    fn a_name_cannot_be_a_path() {
        for name in ["../plan", "a/b", ""] {
            assert!(parsed(&["unitctl", name]).is_err(), "{:?}", name);
        }
    }

    #[test]
    fn a_misspelt_command_still_gets_the_tip() {
        let text = usage_error(&[OsString::from("statsu")]);
        assert!(text.contains("unrecognized subcommand 'statsu'"), "{}", text);
        assert!(text.contains("'status'"), "{}", text);
    }

    #[test]
    fn a_command_of_unitctl_is_not_replaced() {
        let cli = UnitCtl::try_parse_from(["unitctl", "listeners"]).unwrap();
        assert!(matches!(cli.command, Commands::Listeners { .. }));
    }
}
