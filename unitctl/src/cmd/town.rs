//! `unitctl town` for somebody who has only unitctl: it looks for Python and
//! git, downloads the town after a yes, and hands over to the program of the
//! town, `unitctl-town`.  Everything else about the town lives there.

use crate::cmd::external;
use crate::unitctl::UnitCtl;
use crate::unitctl_error::UnitctlError;
use std::ffi::{OsStr, OsString};
use std::io::{stdin, stdout, BufRead, IsTerminal, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const REPOSITORY: &str = "https://github.com/andypost/freeunit-acc";
const BRANCH: &str = "town-stable";
/// Another folder for the code of the town.
const CODE_VARIABLE: &str = "FU_TOWN_CODE";
/// The program of the town in its repository.
const PROGRAM: &str = "town/unitctl-town";
/// The oldest Python that the town runs on.
const PYTHON: (u32, u32) = (3, 9);

/// Returns only when the town could not be started.
pub(crate) fn cmd(cli: &UnitCtl, words: &[OsString]) -> Result<(), UnitctlError> {
    let sockets = cli.control_socket_addresses.as_deref().unwrap_or_default();

    // A program in PATH wins: whoever put it there works on the town itself.
    if let Some(program) = in_path("unitctl-town", &std::env::var_os("PATH").unwrap_or_default()) {
        let mut command = Command::new(&program);
        external::pass_on(&mut command, "unitctl-town", sockets)?;
        let error = command.args(words).exec();
        return Err(refuse(format!("{}: {}", program.display(), error)));
    }

    let code = code_folder()?;
    let program = code.join(PROGRAM);
    let missing = missing_tools(!program.is_file());
    if !missing.is_empty() {
        return Err(refuse(advice(&missing, &System::here())));
    }
    if !program.is_file() {
        download(&code)?;
    }

    let mut command = Command::new("python3");
    external::pass_on(&mut command, "unitctl-town", sockets)?;
    let error = command.arg(&program).args(words).exec();
    Err(refuse(format!("python3: {}", error)))
}

/// Looks in PATH itself.  exec says "permission denied" and not "not found"
/// when PATH has a folder that this user cannot read, as it often has in WSL.
fn in_path(name: &str, path: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(path)
        .map(|folder| folder.join(name))
        .find(|file| file.is_file())
}

fn refuse(message: String) -> UnitctlError {
    UnitctlError::ExternalCommandError { message }
}

fn code_folder() -> Result<PathBuf, UnitctlError> {
    let set = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    if let Some(folder) = set(CODE_VARIABLE) {
        return Ok(PathBuf::from(folder));
    }
    set("HOME")
        .map(|home| PathBuf::from(home).join(".local/share/fu-town-code"))
        .ok_or_else(|| {
            refuse(format!(
                "HOME is not set: name a folder for the town in {}",
                CODE_VARIABLE
            ))
        })
}

/// The tools that are not there, or too old.  On a Mac without the command line
/// tools both programs exist and only fail, so each one has to answer.
fn missing_tools(with_git: bool) -> Vec<&'static str> {
    let answer = |program: &str, argument: &str| {
        let output = Command::new(program).arg(argument).output().ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let mut missing = Vec::new();
    if !answer("python3", "--version").is_some_and(|text| new_enough(&text)) {
        missing.push("python3");
    }
    if with_git && answer("git", "--version").is_none() {
        missing.push("git");
    }
    missing
}

/// Reads "Python 3.13.1".
fn new_enough(version: &str) -> bool {
    let mut numbers = version
        .trim()
        .trim_start_matches("Python ")
        .split('.')
        .map_while(|part| part.parse::<u32>().ok());
    matches!((numbers.next(), numbers.next()), (Some(major), Some(minor)) if (major, minor) >= PYTHON)
}

#[derive(Debug, PartialEq)]
enum System {
    MacOs,
    /// The command that installs packages, when the distribution is known.
    Linux(Option<&'static str>),
}

impl System {
    fn here() -> Self {
        if cfg!(target_os = "macos") {
            return System::MacOs;
        }
        System::of_release(&std::fs::read_to_string("/etc/os-release").unwrap_or_default())
    }

    /// From the text of /etc/os-release: ID, then the relatives in ID_LIKE.
    fn of_release(text: &str) -> Self {
        let value = |key: &str| {
            text.lines()
                .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
                .map(|value| value.trim_matches(|c| c == '"' || c == '\'').to_string())
                .unwrap_or_default()
        };
        let names = format!("{} {}", value("ID"), value("ID_LIKE"));
        System::Linux(names.split_whitespace().find_map(|name| match name {
            "debian" | "ubuntu" => Some("sudo apt-get install"),
            "fedora" | "rhel" => Some("sudo dnf install"),
            "alpine" => Some("sudo apk add"),
            "arch" => Some("sudo pacman -S"),
            "suse" | "opensuse" => Some("sudo zypper install"),
            _ => None,
        }))
    }
}

fn advice(missing: &[&str], system: &System) -> String {
    let what = missing
        .iter()
        .map(|name| match *name {
            "python3" => format!("Python {}.{} or newer", PYTHON.0, PYTHON.1),
            name => name.to_string(),
        })
        .collect::<Vec<_>>()
        .join(" and ");
    let how = match system {
        System::MacOs => {
            "Install the command line tools of Apple, which have both:\n\n  xcode-select --install".to_string()
        }
        System::Linux(Some(install)) => format!("Install it:\n\n  {} {}", install, missing.join(" ")),
        System::Linux(None) => "Install it with the package manager of your system.".to_string(),
    };
    format!("The town needs {}. {}\n\nThen run 'unitctl town' again.", what, how)
}

/// Clones the town into the folder, after a yes.
fn download(code: &Path) -> Result<(), UnitctlError> {
    if code.exists() {
        return Err(refuse(format!(
            "{} is there and has no {}. Move it away, or name another folder in {}",
            code.display(),
            PROGRAM,
            CODE_VARIABLE
        )));
    }
    if !stdin().is_terminal() {
        return Err(refuse(format!(
            "The town is not on this machine, and nobody is here to agree to the download. Get it yourself:\n\n  \
             git clone --depth 1 --branch {} {} '{}'",
            BRANCH,
            REPOSITORY,
            code.display()
        )));
    }
    println!("The FreeUnit town is not on this machine yet.");
    println!("  from  {} (branch {})", REPOSITORY, BRANCH);
    println!("  to    {}", code.display());
    print!("Download it? [Y/n] ");
    stdout().flush()?;
    let mut line = String::new();
    // 0 bytes is the end of the input, which is not a yes.
    if stdin().lock().read_line(&mut line)? == 0 || !agrees(&line) {
        return Err(refuse("Nothing was downloaded.".to_string()));
    }

    // Cloned beside its place and moved there whole, so that a download that
    // broke off is never taken for the town.
    let parent = code
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let fresh = tempfile::Builder::new().prefix(".fu-town-").tempdir_in(parent)?;
    let clone = fresh.path().join("code");
    let status = Command::new("git")
        .args(["clone", "--quiet", "--depth", "1", "--branch", BRANCH, REPOSITORY])
        .arg(&clone)
        .status()?;
    if !status.success() {
        return Err(refuse("The download failed, see the message of git above.".to_string()));
    }
    if !clone.join(PROGRAM).is_file() {
        return Err(refuse(format!(
            "{} has no {} on its branch {}.",
            REPOSITORY, PROGRAM, BRANCH
        )));
    }
    std::fs::rename(&clone, code)?;
    Ok(())
}

fn agrees(line: &str) -> bool {
    matches!(line.trim().to_lowercase().as_str(), "" | "y" | "yes")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unitctl::Commands;
    use clap::Parser;

    #[test]
    fn the_words_of_the_town_are_its_own() {
        for line in [
            vec!["unitctl", "town"],
            vec!["unitctl", "town", "--help"],
            vec!["unitctl", "town", "up", "-s", "x", "--port", "1"],
        ] {
            match UnitCtl::try_parse_from(&line).unwrap().command {
                Commands::Town { words } => assert_eq!(words, line[2..]),
                other => panic!("parsed as {:?}", other),
            }
        }
    }

    #[test]
    fn a_program_in_path_is_found_past_a_folder_that_is_not_there() {
        let folder = tempfile::tempdir().unwrap();
        let path = std::env::join_paths([Path::new("/nowhere"), folder.path()]).unwrap();
        assert_eq!(in_path("unitctl-town", &path), None);
        std::fs::write(folder.path().join("unitctl-town"), "").unwrap();
        assert_eq!(in_path("unitctl-town", &path), Some(folder.path().join("unitctl-town")));
    }

    #[test]
    fn python_has_an_oldest_version() {
        for good in ["Python 3.9.0", "Python 3.13.1\n", "Python 3.15.0rc1", "Python 4.0"] {
            assert!(new_enough(good), "{}", good);
        }
        for bad in ["Python 2.7.18", "Python 3.8.20", "", "xcrun: error"] {
            assert!(!new_enough(bad), "{}", bad);
        }
    }

    #[test]
    fn a_distribution_is_known_by_itself_or_by_its_relatives() {
        let command = |text| match System::of_release(text) {
            System::Linux(command) => command.unwrap_or("none"),
            System::MacOs => "macos",
        };
        assert_eq!(command("NAME=x\nID=alpine\n"), "sudo apk add");
        assert_eq!(
            command("ID=linuxmint\nID_LIKE=\"ubuntu debian\"\n"),
            "sudo apt-get install"
        );
        assert_eq!(
            command("ID=\"rocky\"\nID_LIKE=\"rhel centos fedora\"\n"),
            "sudo dnf install"
        );
        assert_eq!(
            command("ID=opensuse-leap\nID_LIKE=\"suse opensuse\"\n"),
            "sudo zypper install"
        );
        assert_eq!(command("ID=nixos\n"), "none");
        assert_eq!(command(""), "none");
    }

    #[test]
    fn the_advice_names_what_is_missing_and_the_command() {
        let text = advice(&["python3", "git"], &System::Linux(Some("sudo dnf install")));
        assert!(text.contains("Python 3.9 or newer and git"), "{}", text);
        assert!(text.contains("  sudo dnf install python3 git\n"), "{}", text);
        assert!(advice(&["git"], &System::MacOs).contains("xcode-select --install"));
    }

    #[test]
    fn only_a_yes_or_enter_agrees() {
        assert!(agrees("\n") && agrees("Y\n") && agrees(" yes \n"));
        assert!(!agrees("n\n") && !agrees("what\n"));
    }
}
