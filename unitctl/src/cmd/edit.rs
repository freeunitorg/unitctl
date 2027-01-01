use crate::inputfile::{InputFile, InputFormat};
use crate::requests::{send_config_deserialize_response, send_empty_body_read_bytes};
use crate::unitctl::UnitCtl;
use crate::unitctl_error::ControlSocketErrorKind;
use crate::{wait, OutputFormat, UnitctlError};
use std::ffi::OsString;
use std::path::Path;
use std::process::Command;
use unit_client_rs::json_body;
use unit_client_rs::unit_client::{UnitClient, UnitSerializableMap};

const EDITOR_KNOWN_LIST: [&str; 8] = [
    "sensible-editor",
    "editor",
    "vim",
    "nano",
    "nvim",
    "vi",
    "pico",
    "emacs",
];

pub(crate) fn cmd(cli: &UnitCtl, output_format: OutputFormat) -> Result<(), UnitctlError> {
    if cli
        .control_socket_addresses
        .as_ref()
        .is_some_and(|addrs| addrs.len() > 1)
    {
        return Err(UnitctlError::ControlSocketError {
            kind: ControlSocketErrorKind::General,
            message: "too many control sockets. specify at most one.".to_string(),
        });
    }

    let mut control_sockets = wait::wait_for_sockets(cli)?;
    let client = UnitClient::new(control_sockets.pop().unwrap());
    // Get latest configuration.  Editing means handing it back, and the way
    // back runs the file through serde_json, whose strings are Rust strings:
    // bytes Unit stores but UTF-8 cannot carry would be replaced by the mere
    // act of opening the editor.  Refuse rather than rewrite a configuration
    // the user only meant to look at.
    // UnitSerializableMap and not serde_json::Value: a configuration is a JSON
    // object, and the type is what keeps a 200 carrying "null", an array or a
    // bare string -- an intermediary talking -- from being opened in the editor
    // and handed back as the whole configuration.
    let raw_config = send_empty_body_read_bytes(&client, "GET", "/config")?;
    let current_config: UnitSerializableMap = match json_body::decode(&raw_config) {
        Ok((config, fidelity)) if fidelity.is_exact() => config,
        Ok((_, fidelity)) => {
            return Err(UnitctlError::UndecodableConfiguration {
                path: "/config".to_string(),
                members: fidelity.members(),
                values: fidelity.replaced_values(),
                names: fidelity.replaced_names(),
            })
        }
        // Name the path, as the JsonError this replaced did: "expected value at
        // line 1 column 1" on its own does not say what was being read -- and
        // show the body, because a 200 carrying an intermediary's page is the
        // ordinary way this arm is reached.
        Err(error) => {
            return Err(UnitctlError::DeserializationError {
                message: format!("/config: {}\n{}", error, json_body::body_for_display(&raw_config)),
            })
        }
    };

    // Write JSON to temporary file - this file will automatically be deleted by the OS when
    // the last file handle to it is removed.
    let mut temp_file = tempfile::Builder::new()
        .prefix("unitctl-")
        .suffix(".json")
        .tempfile()
        .map_err(|e| UnitctlError::IoError { source: e })?;

    // Pretty format JSON received from Unit and write to the temporary file
    serde_json::to_writer_pretty(temp_file.as_file_mut(), &current_config)
        .map_err(|e| UnitctlError::SerializationError { message: e.to_string() })?;

    // Load edited file
    let temp_file_path = temp_file.path();
    let before = std::fs::read(temp_file_path).map_err(|e| UnitctlError::IoError { source: e })?;

    // The temporary file holds what Unit returned, pretty-printed above, and
    // whatever the editor leaves in it is sent as it is.  Reading it as JSON5
    // would let a comment be written here, but it would also parse and
    // re-serialize the file, which is what this path no longer does.
    let inputfile = InputFile::FileWithFormat(temp_file_path.into(), InputFormat::Json);
    let edited = open_editor(temp_file_path);
    // The bytes and not the time of the change: an editor can keep the time.
    let after = std::fs::read(temp_file_path).ok();
    let unchanged = after.as_ref() == Some(&before);
    if let Err(error) = edited {
        // Saved, and then the editor failed: the work is not thrown away.
        if after.is_some() && !unchanged {
            keep_edit(temp_file);
        }
        return Err(error);
    }

    // Check if file was modified before sending to Unit
    if unchanged {
        eprintln!("File was not modified - no changes will be sent to Unit");
        return Ok(());
    }

    // Send edited file to Unit to overwrite current configuration
    match send_config_deserialize_response(&client, "PUT", "/config", &inputfile) {
        Ok(status) => output_format.write_to_stdout(&status),
        Err(error) => {
            keep_edit(temp_file);
            Err(error)
        }
    }
}

/// Keeps the edited file when it cannot be sent, so the work in the editor is
/// not lost, and says where it is.  It stays readable by its owner only, as
/// it was made: a configuration can hold secrets.
fn keep_edit(temp_file: tempfile::NamedTempFile) {
    match temp_file.keep() {
        Ok((_, path)) => eprintln!("Your edited configuration is kept in {}", path.display()),
        Err(error) => eprintln!("Cannot keep the edited configuration: {}", error.error),
    }
}

/// The editor command: $VISUAL, then $EDITOR, then the first editor of the
/// known list found in $PATH.
///
/// A variable is run through the shell, as git does, so that "code --wait"
/// and "emacsclient -t" work and a multi-call binary, such as BusyBox vi,
/// keeps the name it was called by.  unitctl used to look the value up as
/// one file name and follow its symlinks, which ran "busybox FILE".
fn editor_command(
    visual: Option<OsString>,
    editor: Option<OsString>,
    path: Option<OsString>,
    file: &Path,
) -> Option<Command> {
    if let Some((name, value)) = [("VISUAL", visual), ("EDITOR", editor)]
        .into_iter()
        .find_map(|(name, value)| value.filter(|value| !value.is_empty()).map(|value| (name, value)))
    {
        let mut script = value;
        script.push(" \"$@\"");
        let mut command = Command::new("sh");
        command.arg("-c").arg(script).arg(name).arg(file);
        return Some(command);
    }

    let path = path?;
    EDITOR_KNOWN_LIST.iter().find_map(|editor| {
        std::env::split_paths(&path)
            .map(|directory| directory.join(editor))
            .find(|candidate| is_executable(candidate))
            .map(|found| {
                let mut command = Command::new(found);
                command.arg(file);
                command
            })
    })
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

/// Start an editor with a given path
pub fn open_editor(path: &Path) -> Result<(), UnitctlError> {
    let mut command = editor_command(
        std::env::var_os("VISUAL"),
        std::env::var_os("EDITOR"),
        std::env::var_os("PATH"),
        path,
    )
    .ok_or_else(|| UnitctlError::EditorError {
        message: "Could not find an editor: set VISUAL or EDITOR".to_string(),
    })?;
    let status = command.status().map_err(|e| UnitctlError::EditorError {
        message: format!("Could not open editor: {}", e),
    })?;
    if status.success() {
        Ok(())
    } else {
        Err(UnitctlError::EditorError {
            message: format!("Editor exited with non-zero status: {}", status),
        })
    }
}

#[cfg(test)]
mod editor_tests {
    use super::*;

    fn parts(command: &Command) -> (String, Vec<String>) {
        (
            command.get_program().to_string_lossy().into_owned(),
            command
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect(),
        )
    }

    #[test]
    fn visual_comes_first_and_runs_through_the_shell() {
        let file = Path::new("/tmp/config.json");
        let command = editor_command(Some("code --wait".into()), Some("vi".into()), None, file).expect("a command");
        assert_eq!(
            parts(&command),
            (
                "sh".to_string(),
                vec![
                    "-c".to_string(),
                    "code --wait \"$@\"".to_string(),
                    "VISUAL".to_string(),
                    "/tmp/config.json".to_string()
                ]
            )
        );

        let command = editor_command(Some("".into()), Some("vi".into()), None, file).expect("a command");
        assert_eq!(parts(&command).1[1], "vi \"$@\"");
    }

    #[test]
    fn the_known_list_is_searched_in_path_without_following_links() {
        let directory = std::env::temp_dir().join(format!("unitctl-editor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        // A BusyBox-like link: vi -> busybox.  The link is run as "vi".
        let busybox = directory.join("busybox");
        std::fs::write(&busybox, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&busybox, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(&busybox, directory.join("vi")).unwrap();

        let command =
            editor_command(None, None, Some(directory.clone().into_os_string()), Path::new("f")).expect("a command");
        assert_eq!(parts(&command).0, directory.join("vi").to_string_lossy());

        assert!(editor_command(None, None, Some("/nonexistent".into()), Path::new("f")).is_none());
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
