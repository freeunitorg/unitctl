use std::fmt::{Display, Formatter};
use std::io::Error as IoError;
use unit_client_rs::unit_client::UnitClientError;

use custom_error::custom_error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ControlSocketErrorKind {
    NotFound,
    Parse,
    General,
}

impl Display for ControlSocketErrorKind {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "{:?}", self)
    }
}

custom_error! {pub UnitctlError
    ControlSocketError { kind: ControlSocketErrorKind, message: String } = "{message}",
    CertificateError { message: String } = "Certificate error: {message}",
    EditorError { message: String } = "Error opening editor: {message}",
    NoUnitInstancesError = "No running unit instances found",
    MultipleUnitInstancesError {
        suggestion: String} = "Multiple unit instances found: {suggestion}",
    NoSocketPathError = "Unable to detect socket path from running instance",
    ControlApiDisabledError {
        status_socket: String } = "The running instance has no control API (unitd --control none). Only its status can be read, as `unitctl status` and `unitctl web` do, through the read-only status socket {status_socket}",
    UnitClientError { source: UnitClientError } = "Unit client error: {source}",
    SerializationError { message: String } = "Serialization error: {message}",
    DeserializationError { message: String } = "Deserialization error: {message}",
    IoError { source: IoError } = "IO error: {source}",
    PathNotFound { path: String } = "Path not found: {path}",
    NotADirectory { path: String } = "Not a directory: {path}",
    UnknownInputFileType { path: String } = "Unknown input type for file: {path}",
    NoFilesImported = "All imports failed",
    SomeImportsFailed { failed: usize, total: usize } = "{failed} of {total} imports failed",
    NothingToImport { path: String } = "Nothing to import in {path}: no .json, .pem or .js file",
    SeveralConfigurations { paths: String } = "Several configuration files, and each would replace the whole configuration: {paths}. Keep one",
    SeveralFilesOfOneName { name: String, paths: String } = "Several files would be stored as {name}: {paths}. Keep one",
    UndecodableConfiguration {
        path: String,
        members: String,
        values: String,
        names: String } = "The configuration at {path} holds bytes that are not valid UTF-8: {members}",
    WaitTimeoutError = "Timeout waiting for unit to start has been exceeded",
    ServeError { message: String } = "{message}",
    UnknownCommandError { usage: String, program: String } = "{usage}\nThere is no program {program} in PATH either.",
    ExternalCommandError { message: String } = "{message}",
}

impl UnitctlError {
    pub fn exit_code(&self) -> u8 {
        match self {
            // The status that clap gives a usage error.
            UnitctlError::UnknownCommandError { .. } => 2,
            UnitctlError::NoUnitInstancesError => 10,
            UnitctlError::MultipleUnitInstancesError { .. } => 11,
            UnitctlError::NoSocketPathError | UnitctlError::ControlApiDisabledError { .. } => 12,
            UnitctlError::UnitClientError { .. } => 13,
            UnitctlError::WaitTimeoutError => 14,
            _ => 99,
        }
    }
}

/// Prints an error on stderr: its message, and advice where there is any.
pub fn eprint_error(error: &UnitctlError) {
    match error {
        // The suggestion is the whole message, list of instances included.
        UnitctlError::MultipleUnitInstancesError { suggestion } => {
            eprintln!("{}", suggestion);
        }
        UnitctlError::UnitClientError {
            source: source @ UnitClientError::SocketPermissionsError { .. },
        } => {
            eprintln!("{}", source);
            eprintln!("Try running again with the same permissions as the unit control socket");
        }
        UnitctlError::UndecodableConfiguration {
            path, values, names, ..
        } => {
            // The sentence itself is the one custom_error! already defines, so
            // that the two cannot drift apart.
            eprintln!("{}", error);
            eprintln!("Editing it would replace them, so unitctl will not open it.");
            eprintln!("Read it with 'unitctl execute -m GET -p {}'.", path);
            eprintln!("The bytes appear there as U+FFFD.");

            // A replaced value and a replaced name need different advice.
            if !values.is_empty() {
                eprintln!();
                eprintln!("These members hold a replaced byte in their value: {}", values);
                eprintln!("Repair each one with a PUT to its own path.");
            }

            if !names.is_empty() {
                eprintln!();
                eprintln!("These are member names, not values: {}", names);
                eprintln!("A PUT cannot repair them.  The path shown holds U+FFFD where the server");
                eprintln!("holds a byte, so it names a member that does not exist.  Get the name as");
                eprintln!("stored from 'unitctl export', which keeps the server's bytes.  Then");
                eprintln!("rewrite the nearest parent that decodes: its object, or {}.", path);
            }
        }
        _ => {
            eprintln!("{}", error);
        }
    }
}
