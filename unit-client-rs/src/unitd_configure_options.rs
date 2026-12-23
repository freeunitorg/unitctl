use custom_error::custom_error;
use std::borrow::Cow;
use std::collections::HashMap;
use std::error::Error as stdError;
use std::io::{BufRead, BufReader, Lines};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

custom_error! {UnitdStderrParseError
    VersionNotFound = "Version string output not found",
    BuildSettingsNotFound = "Build settings not found"
}

#[derive(Debug, Clone)]
pub struct UnitdConfigureOptions {
    pub version: Cow<'static, str>,
    pub all_flags: Cow<'static, str>,
    /// The compiled-in defaults that "unitd --help" prints, by option name
    /// without "--": "control", "pid", "log", "modulesdir", "statedir",
    /// "tmpdir", "user", "group".
    pub defaults: HashMap<String, String>,
}

impl UnitdConfigureOptions {
    pub fn new(unitd_path: &Path) -> Result<UnitdConfigureOptions, Box<dyn stdError>> {
        fn parse_configure_settings_from_unitd_stderr_output<B: BufRead>(
            lines: &mut Lines<B>,
        ) -> Result<UnitdConfigureOptions, Box<dyn stdError>> {
            const VERSION_PREFIX: &str = "unit version: ";
            const CONFIGURED_AS_PREFIX: &str = "configured as ";
            const CONFIGURE_PREFIX: &str = "configured as ./configure ";

            fn aggregate_parsable_lines(
                mut accum: (Option<String>, Option<String>),
                line: String,
            ) -> (Option<String>, Option<String>) {
                if line.starts_with(VERSION_PREFIX) {
                    accum.0 = line.strip_prefix(VERSION_PREFIX).map(|l| l.to_string());
                } else if line.starts_with(CONFIGURED_AS_PREFIX) {
                    accum.1 = line.strip_prefix(CONFIGURE_PREFIX).map(|l| l.to_string());
                }

                accum
            }

            let options_lines = lines
                .filter_map(|line| line.ok())
                .fold((None, None), aggregate_parsable_lines);

            if options_lines.0.is_none() {
                return Err(Box::new(UnitdStderrParseError::VersionNotFound) as Box<dyn stdError>);
            } else if options_lines.1.is_none() {
                return Err(Box::new(UnitdStderrParseError::BuildSettingsNotFound) as Box<dyn stdError>);
            }

            Ok(UnitdConfigureOptions {
                version: options_lines.0.unwrap().into(),
                all_flags: options_lines.1.unwrap().into(),
                defaults: HashMap::new(),
            })
        }

        let program = unitd_path.as_os_str();
        let child = Command::new(program)
            .arg("--version")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let output = child.wait_with_output()?;
        let err = BufReader::new(&*output.stderr);
        let mut options = parse_configure_settings_from_unitd_stderr_output(&mut err.lines())?;

        // The defaults are what configure computed from all its options,
        // so they are read from unitd, not worked out again here.  A unitd
        // whose --help fails still has its version and flags.
        if let Ok(help) = Command::new(program).arg("--help").stdin(Stdio::null()).output() {
            options.defaults = parse_help_defaults(&String::from_utf8_lossy(&help.stdout));
        }
        Ok(options)
    }

    /// The value of a configure option such as "--prefix=/usr": the whole
    /// name must match, so "log" does not find "--logdir=".
    pub fn get_flag_value(&self, flag_name: &str) -> Option<String> {
        let prefix = format!("--{}=", flag_name);
        self.all_flags
            .split_ascii_whitespace()
            .find_map(|flag| flag.strip_prefix(prefix.as_str()))
            .map(str::to_owned)
    }

    fn default_path(&self, names: &[&str]) -> Option<Box<Path>> {
        names
            .iter()
            .find_map(|name| self.defaults.get(*name))
            .map(|path| PathBuf::from(path).into_boxed_path())
    }

    pub fn default_control_api_socket_address(&self) -> Option<String> {
        self.defaults.get("control").cloned()
    }

    pub fn default_pid_path(&self) -> Option<Box<Path>> {
        self.default_path(&["pid"])
    }

    pub fn default_log_path(&self) -> Option<Box<Path>> {
        self.default_path(&["log"])
    }

    /// "--modulesdir" since NGINX Unit 1.30, "--modules" before.
    pub fn default_modules_directory(&self) -> Option<Box<Path>> {
        self.default_path(&["modulesdir", "modules"])
    }

    pub fn default_state_directory(&self) -> Option<Box<Path>> {
        self.default_path(&["statedir", "state"])
    }

    pub fn default_tmp_directory(&self) -> Option<Box<Path>> {
        self.default_path(&["tmpdir", "tmp"])
    }
}

/// Reads the defaults from the output of "unitd --help": an option line
/// "  --control ADDRESS    set address ..." and, below it, a line
/// "                       default: \"unix:/var/run/control.unit.sock\"".
/// See nxt_runtime_conf_read_cmd() in src/nxt_runtime.c.
fn parse_help_defaults(help: &str) -> HashMap<String, String> {
    let mut defaults = HashMap::new();
    let mut option: Option<&str> = None;
    for line in help.lines() {
        let text = line.trim_start();
        if let Some(rest) = text.strip_prefix("--") {
            option = rest.split_whitespace().next();
        } else if let (Some(name), Some(value)) = (option, text.strip_prefix("default: \"")) {
            if let Some(value) = value.strip_suffix('"') {
                defaults.insert(name.to_string(), value.to_string());
            }
            option = None;
        }
    }
    defaults
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unitd_instance;
    use crate::unitd_instance::UNITD_PATH_ENV_KEY;

    fn options(all_flags: &str) -> UnitdConfigureOptions {
        UnitdConfigureOptions {
            version: Default::default(),
            all_flags: Cow::from(all_flags.to_string()),
            defaults: HashMap::new(),
        }
    }

    #[test]
    fn a_flag_value_needs_the_whole_name() {
        let options =
            options("--prefix=/usr --logdir=/var/log/unit --log=/var/log/unit/unit.log --statedir=/var/lib/unit");
        assert_eq!(options.get_flag_value("prefix").as_deref(), Some("/usr"));
        assert_eq!(options.get_flag_value("log").as_deref(), Some("/var/log/unit/unit.log"));
        assert_eq!(options.get_flag_value("state"), None);
        assert_eq!(options.get_flag_value("fobar"), None);
    }

    /// The help text of FreeUnit 1.38 (src/nxt_runtime.c), as a default
    /// build prints it.
    const HELP: &str = "
unit options:

  --version            print unit version and configure options

  --no-daemon          run unit in non-daemon mode

  --control ADDRESS    set address of control API socket
                       default: \"unix:/usr/local/var/run/unit/control.unit.sock\"

  --control-mode MODE  set mode of the control API socket
                       default: 0600

  --control-user USER    set the owner of the control API socket

  --pid FILE           set pid filename
                       default: \"/usr/local/var/run/unit/unit.pid\"

  --log FILE           set log filename
                       default: \"/usr/local/var/log/unit/unit.log\"

  --modulesdir DIR     set modules directory name
                       default: \"/usr/local/lib/unit/modules\"

  --statedir DIR       set state directory name
                       default: \"/usr/local/var/lib/unit\"

  --tmpdir DIR         set tmp directory name
                       default: \"/tmp\"

  --modules DIR        [deprecated] synonym for --modulesdir
  --state DIR          [deprecated] synonym for --statedir
  --tmp DIR            [deprecated] synonym for --tmpdir

  --user USER          set non-privileged processes to run as specified user
                       default: \"nobody\"

  --group GROUP        set non-privileged processes to run as specified group
                       default: user's primary group
";

    #[test]
    fn the_defaults_come_from_the_help_text() {
        let mut options = options("");
        options.defaults = parse_help_defaults(HELP);
        assert_eq!(
            options.default_control_api_socket_address().as_deref(),
            Some("unix:/usr/local/var/run/unit/control.unit.sock")
        );
        assert_eq!(
            options.default_pid_path().as_deref(),
            Some(Path::new("/usr/local/var/run/unit/unit.pid"))
        );
        assert_eq!(
            options.default_modules_directory().as_deref(),
            Some(Path::new("/usr/local/lib/unit/modules"))
        );
        assert_eq!(options.default_tmp_directory().as_deref(), Some(Path::new("/tmp")));
        assert_eq!(options.defaults.get("user").map(String::as_str), Some("nobody"));
        // "default: 0600" is not quoted, and "user's primary group" is not a path.
        assert_eq!(options.defaults.get("control-mode"), None);
        assert_eq!(options.defaults.get("group"), None);
    }

    #[test]
    #[ignore] // run this one manually - not in CI
    fn can_run_unitd() {
        let specific_path = std::env::var(UNITD_PATH_ENV_KEY).map_err(|error| Box::new(error) as Box<dyn stdError>);
        let unitd_path = unitd_instance::find_executable_path(specific_path);
        let config_options = UnitdConfigureOptions::new(&unitd_path.unwrap());
        match config_options {
            Ok(options) => {
                println!("{:?}", options)
            }
            Err(error) => panic!("{}", error),
        };
    }
}
