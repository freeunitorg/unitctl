use std::error::Error as StdError;
use std::io::{Error as IoError, ErrorKind};

use crate::runtime_flags::RuntimeFlags;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct UnitdCmd {
    pub(crate) process_executable_path: Option<Box<Path>>,
    pub version: Option<String>,
    pub flags: Option<RuntimeFlags>,
}

impl UnitdCmd {
    pub(crate) fn new<S>(full_cmd: S, binary_name: &str) -> Result<UnitdCmd, Box<dyn StdError>>
    where
        S: Into<String>,
    {
        let process_cmd: String = full_cmd.into();
        let parsable = process_cmd
            .strip_prefix("unit: main v")
            .and_then(|s| s.strip_suffix(']'));
        if parsable.is_none() {
            let msg = format!("cmd does not have the expected format: {}", process_cmd);
            return Err(IoError::new(ErrorKind::InvalidInput, msg).into());
        }
        let parts = parsable
            .expect("Unable to parse cmd")
            .splitn(2, " [")
            .collect::<Vec<&str>>();

        if parts.len() != 2 {
            let msg = format!("cmd does not have the expected format: {}", process_cmd);
            return Err(IoError::new(ErrorKind::InvalidInput, msg).into());
        }

        let version = Some(parts[0].to_string());
        let executable_path = UnitdCmd::parse_executable_path_from_cmd(parts[1], binary_name);
        let flags = UnitdCmd::parse_runtime_flags_from_cmd(parts[1]);

        Ok(UnitdCmd {
            process_executable_path: executable_path,
            version,
            flags,
        })
    }

    fn parse_executable_path_from_cmd<S>(full_cmd: S, binary_name: &str) -> Option<Box<Path>>
    where
        S: Into<String>,
    {
        let cmd = full_cmd.into();
        if cmd.is_empty() {
            return None;
        }

        // The binary is the first word that ends with "/unitd" or is
        // "unitd": "/opt/unitd-1.38/sbin/unitd" holds the name earlier, in a
        // directory name.
        let end = cmd.match_indices(binary_name).map(|(start, _)| start).find(|&start| {
            let before = &cmd[..start];
            let after = &cmd[start + binary_name.len()..];
            (before.is_empty() || before.ends_with('/')) && (after.is_empty() || after.starts_with(' '))
        })? + binary_name.len();

        Some(PathBuf::from(&cmd[..end]).into_boxed_path())
    }

    fn parse_runtime_flags_from_cmd<S>(full_cmd: S) -> Option<RuntimeFlags>
    where
        S: Into<String>,
    {
        let cmd = full_cmd.into();
        if cmd.is_empty() {
            return None;
        }

        // Split out everything in between the brackets [ and ]
        let split = cmd.trim_end_matches(']').splitn(2, '[').collect::<Vec<&str>>();
        if split.is_empty() {
            return None;
        }
        /* Now we need to parse a string like this:
         * ./sbin/unitd --no-daemon --tmp /tmp
         * and only return what is after the invoking command */
        split[0]
            .find("--")
            .map(|index| cmd[index..].to_string())
            .map(RuntimeFlags::new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(title: &str) -> Option<PathBuf> {
        UnitdCmd::new(title, "unitd")
            .expect("a title")
            .process_executable_path
            .map(PathBuf::from)
    }

    #[test]
    fn the_binary_is_the_word_that_ends_with_its_name() {
        assert_eq!(
            path("unit: main v1.37.3 [/usr/sbin/unitd --no-daemon]"),
            Some(PathBuf::from("/usr/sbin/unitd"))
        );
        // The name in a directory name came first and cut the path there.
        assert_eq!(
            path("unit: main v1.38.0 [/opt/unitd-1.38/sbin/unitd --control none]"),
            Some(PathBuf::from("/opt/unitd-1.38/sbin/unitd"))
        );
        assert_eq!(path("unit: main v1.38.0 [unitd]"), Some(PathBuf::from("unitd")));
        assert_eq!(path("unit: main v1.38.0 [/usr/sbin/unitd-debug --x]"), None);
    }
}
