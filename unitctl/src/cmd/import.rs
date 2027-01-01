use crate::inputfile::{InputFile, InputFormat};
use crate::unitctl::UnitCtl;
use crate::unitctl_error::UnitctlError;
use crate::{requests, wait};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use unit_client_rs::unit_client::{encode_path_segment, UnitClient, UnitClientError, UnitSerializableMap};
use walkdir::WalkDir;

enum UploadFormat {
    Config,
    PemBundle,
    Javascript,
}

impl TryFrom<&InputFile> for UploadFormat {
    type Error = UnitctlError;

    /// A file this command cannot place is refused, not fatal.  This used to
    /// panic on a format that reached it without a branch here.
    fn try_from(input_file: &InputFile) -> Result<Self, Self::Error> {
        if input_file.is_config() {
            Ok(UploadFormat::Config)
        } else if input_file.is_pem_bundle() {
            Ok(UploadFormat::PemBundle)
        } else if input_file.is_javascript() {
            Ok(UploadFormat::Javascript)
        } else {
            Err(UnitctlError::UnknownInputFileType {
                path: input_file.to_path()?.to_string_lossy().into(),
            })
        }
    }
}

impl UploadFormat {
    fn upload_path(&self, path: &Path) -> String {
        match self {
            UploadFormat::Config => "/config".to_string(),
            UploadFormat::PemBundle => format!("/certificates/{}.pem", encode_path_segment(&Self::file_stem(path))),
            UploadFormat::Javascript => format!("/js_modules/{}.js", encode_path_segment(&Self::file_stem(path))),
        }
    }

    fn file_stem(path: &Path) -> String {
        path.file_stem().unwrap_or_default().to_string_lossy().into()
    }

    /// Certificates and modules go first, so a configuration that names
    /// them finds them.
    fn order(&self) -> u8 {
        match self {
            UploadFormat::PemBundle | UploadFormat::Javascript => 0,
            UploadFormat::Config => 1,
        }
    }
}

/// How deep the directory is read: its own files, and the files of its
/// subdirectories, such as certificates/snake.pem.  Deeper trees, such as
/// node_modules of an application, are not read.
const MAX_DEPTH: usize = 2;

/// A file to send, found in the directory.
struct Upload {
    path: PathBuf,
    format: UploadFormat,
}

pub fn cmd(cli: &UnitCtl, directory: &Path) -> Result<(), UnitctlError> {
    if !directory.exists() {
        return Err(UnitctlError::PathNotFound {
            path: directory.to_string_lossy().into(),
        });
    }

    // Decide what to send before anything is sent.
    let uploads = find_uploads(directory)?;

    let clients: Vec<_> = wait::wait_for_sockets(cli)?.into_iter().map(UnitClient::new).collect();

    let mut total = 0;
    let mut failed = 0;
    for upload in &uploads {
        for client in &clients {
            total += 1;
            if send(upload, client).is_err() {
                failed += 1;
            }
        }
    }

    match failed {
        0 => {
            println!("Imported {} files", total);
            Ok(())
        }
        _ if failed == total => Err(UnitctlError::NoFilesImported),
        _ => Err(UnitctlError::SomeImportsFailed { failed, total }),
    }
}

/// The files to send, certificates and modules first.  A configuration is
/// taken only from the top of the directory, and only one: each one sent
/// would replace the whole configuration of the server.
fn find_uploads(directory: &Path) -> Result<Vec<Upload>, UnitctlError> {
    let mut uploads = vec![];
    for entry in WalkDir::new(directory)
        .follow_links(true)
        .max_depth(MAX_DEPTH)
        .sort_by_file_name()
        .into_iter()
    {
        // What cannot be read is not passed over: the import would be
        // reported as done without it.
        let entry = entry.map_err(|error| UnitctlError::IoError { source: error.into() })?;
        if entry.file_type().is_dir() {
            continue;
        }
        let input_file = InputFile::from(entry.path());
        let Ok(format) = UploadFormat::try_from(&input_file) else {
            eprintln!("Skipping unknown file type: {}", entry.path().to_string_lossy());
            continue;
        };
        if matches!(format, UploadFormat::Config) && entry.depth() > 1 {
            eprintln!(
                "Skipping {}: a configuration is read only from the top of the directory",
                entry.path().to_string_lossy()
            );
            continue;
        }
        uploads.push(Upload {
            path: entry.into_path(),
            format,
        });
    }

    let configs: Vec<String> = uploads
        .iter()
        .filter(|upload| matches!(upload.format, UploadFormat::Config))
        .map(|upload| upload.path.to_string_lossy().into_owned())
        .collect();
    if configs.len() > 1 {
        return Err(UnitctlError::SeveralConfigurations {
            paths: configs.join(", "),
        });
    }
    if uploads.is_empty() {
        return Err(UnitctlError::NothingToImport {
            path: directory.to_string_lossy().into(),
        });
    }

    let mut names = HashMap::new();
    for upload in &uploads {
        if matches!(upload.format, UploadFormat::Config) {
            continue;
        }
        let name = upload.format.upload_path(&upload.path);
        if let Some(other) = names.insert(name.clone(), &upload.path) {
            return Err(UnitctlError::SeveralFilesOfOneName {
                name,
                paths: format!("{}, {}", other.to_string_lossy(), upload.path.to_string_lossy()),
            });
        }
    }

    // A stable sort keeps the file name order within each group.
    uploads.sort_by_key(|upload| upload.format.order());
    Ok(uploads)
}

fn send(upload: &Upload, client: &UnitClient) -> Result<(), UnitctlError> {
    let input_file = InputFile::from(upload.path.as_path());
    let upload_path = upload.format.upload_path(&upload.path);

    let result = match upload.format {
        UploadFormat::Config => {
            requests::send_config_deserialize_response(client, "PUT", upload_path.as_str(), &input_file).map(|_| ())
        }
        UploadFormat::PemBundle => (|| {
            // Check the bundle before anything is sent, so a bad file does
            // not leave the server without a certificate.
            let bytes: Vec<u8> = (&input_file).try_into()?;
            requests::validate_pem(&bytes)?;
            store(client, upload_path.as_str(), || {
                requests::send_pem_deserialize_response(client, "PUT", upload_path.as_str(), bytes.clone()).map(|_| ())
            })
        })(),
        UploadFormat::Javascript => (|| {
            // Read before anything is sent: an unreadable file must not cost
            // the stored module.
            let module = InputFile::Read((&input_file).try_into()?, input_file.format());
            store(client, upload_path.as_str(), || {
                put_module(client, upload_path.as_str(), &module)
            })
        })(),
    };

    match result {
        Ok(()) => {
            eprintln!("Imported {} -> {}", upload.path.to_string_lossy(), upload_path);
            Ok(())
        }
        Err(error) => {
            eprintln!("Error    {} -> {}", upload.path.to_string_lossy(), error);
            Err(error)
        }
    }
}

fn put_module(client: &UnitClient, path: &str, module: &InputFile) -> Result<(), UnitctlError> {
    requests::send_body_deserialize_response::<UnitSerializableMap>(client, "PUT", path, Some(module)).map(|_| ())
}

/// Stores a certificate or a module with `put`.  unitd may refuse a name it
/// already holds; only then is the old one deleted, so a file it refuses for
/// another reason leaves what is stored alone.  A module can be read back, so
/// it is put back when the new one is refused after all.
fn store(client: &UnitClient, path: &str, put: impl Fn() -> Result<(), UnitctlError>) -> Result<(), UnitctlError> {
    match put() {
        Err(error) if already_exists(&error) => {}
        other => return other,
    }

    let old = if path.starts_with("/js_modules/") {
        let source = requests::send_body_deserialize_response::<String>(client, "GET", path, None)?;
        Some(InputFile::Read(source.into_bytes(), InputFormat::JavaScript))
    } else {
        None
    };
    // A refusal, such as of a certificate in use, is the error to report.
    requests::send_empty_body_deserialize_response(client, "DELETE", path)?;
    put().inspect_err(|_| {
        if let Some(old) = &old {
            if let Err(error) = put_module(client, path, old) {
                eprintln!("The old module could not be put back at {}: {}", path, error);
            }
        }
    })
}

fn already_exists(error: &UnitctlError) -> bool {
    matches!(
        error,
        UnitctlError::UnitClientError {
            source: UnitClientError::HttpResponseJsonBodyError { error, .. }
        } if error.ends_with(" already exists.")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::{channel, Receiver};
    use unit_client_rs::control_socket_address::ControlSocket;

    fn input(name: &str) -> InputFile {
        InputFile::from(Path::new(name))
    }

    /// Answers one connection with each of `answers`, and sends back what each
    /// request was.
    fn serve(answers: &'static [(&'static str, &'static str)]) -> (UnitClient, Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("address").port();
        let (seen, requests) = channel();
        std::thread::spawn(move || {
            for (status, body) in answers {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut request = Vec::new();
                let mut buf = [0u8; 1024];
                loop {
                    let read = stream.read(&mut buf).expect("read");
                    request.extend_from_slice(&buf[..read]);
                    let text = String::from_utf8_lossy(&request);
                    let Some((head, sent)) = text.split_once("\r\n\r\n") else {
                        continue;
                    };
                    let length = head
                        .lines()
                        .find_map(|line| line.strip_prefix("Content-Length: "))
                        .map_or(0, |length| length.parse().expect("length"));
                    if sent.len() >= length || read == 0 {
                        let line = head.lines().next().unwrap_or_default().replace(" HTTP/1.1", "");
                        let _ = seen.send(format!("{} {}", line, sent).trim_end().to_string());
                        break;
                    }
                }
                let _ = write!(
                    stream,
                    "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    status,
                    body.len(),
                    body
                );
            }
        });
        let socket = ControlSocket::try_from(format!("127.0.0.1:{}", port)).expect("address");
        (UnitClient::new(socket), requests)
    }

    fn put(client: &UnitClient, path: &str, body: &str) -> Result<(), UnitctlError> {
        store(client, path, || {
            put_module(client, path, &InputFile::Read(body.into(), InputFormat::JavaScript))
        })
    }

    #[test]
    fn nothing_is_deleted_when_a_file_is_refused() {
        let (client, requests) = serve(&[("400 Bad Request", r#"{"error": "Invalid JS module."}"#)]);
        put(&client, "/js_modules/a.js", "new").expect_err("refused");
        assert_eq!(requests.iter().collect::<Vec<_>>(), ["PUT /js_modules/a.js new"]);
    }

    #[test]
    fn a_module_is_put_back_when_the_new_one_is_refused() {
        const OK: &str = r#"{"success": "Done."}"#;
        let (client, requests) = serve(&[
            ("400 Bad Request", r#"{"error": "JS module already exists."}"#),
            ("200 OK", r#""old""#),
            ("200 OK", OK),
            ("400 Bad Request", r#"{"error": "Invalid JS module."}"#),
            ("200 OK", OK),
        ]);
        put(&client, "/js_modules/a.js", "new").expect_err("refused");
        assert_eq!(
            requests.iter().collect::<Vec<_>>(),
            [
                "PUT /js_modules/a.js new",
                "GET /js_modules/a.js",
                "DELETE /js_modules/a.js",
                "PUT /js_modules/a.js new",
                "PUT /js_modules/a.js old",
            ]
        );
    }

    #[test]
    fn two_files_of_one_name_and_a_file_that_cannot_be_read_stop_the_import() {
        let directory = tempfile::tempdir().expect("directory");
        std::fs::create_dir(directory.path().join("old")).expect("mkdir");
        std::fs::write(directory.path().join("a.pem"), "new").expect("write");
        std::fs::write(directory.path().join("old/a.pem"), "old").expect("write");
        let error = find_uploads(directory.path()).err().expect("one name");
        assert!(matches!(error, UnitctlError::SeveralFilesOfOneName { .. }), "{}", error);

        std::fs::remove_file(directory.path().join("old/a.pem")).expect("remove");
        std::os::unix::fs::symlink("nowhere", directory.path().join("old/b.pem")).expect("symlink");
        let error = find_uploads(directory.path()).err().expect("a dangling link");
        assert!(error.to_string().contains("b.pem"), "{}", error);
    }

    /// Each format this command can place has its own destination, and the
    /// ".js" case is the one `execute` used to abort on.
    #[test]
    fn every_known_format_has_an_upload_path() {
        let cases = [
            ("conf.json", "/config"),
            ("bundle.pem", "/certificates/bundle.pem"),
            ("mod.js", "/js_modules/mod.js"),
        ];

        for (name, expected) in cases {
            let file = input(name);
            let format = UploadFormat::try_from(&file).expect("a known format");

            assert_eq!(format.upload_path(Path::new(name)), expected);
        }
    }

    #[test]
    fn a_name_with_a_space_or_a_slash_stays_one_segment() {
        let file = input("my cert.pem");
        let format = UploadFormat::try_from(&file).expect("a known format");
        assert_eq!(
            format.upload_path(Path::new("my cert.pem")),
            "/certificates/my%20cert.pem"
        );
    }

    fn tree(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("unitctl-import-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&root);
        for (name, body) in files {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        }
        root
    }

    fn names(uploads: &[Upload], root: &Path) -> Vec<String> {
        uploads
            .iter()
            .map(|u| u.path.strip_prefix(root).unwrap().to_string_lossy().into_owned())
            .collect()
    }

    /// The case found in review: an application tree under the directory
    /// sent each package.json as a whole configuration.
    #[test]
    fn a_configuration_below_the_top_is_not_sent() {
        let root = tree(
            "deep",
            &[
                ("config.json", "{}"),
                ("app/package.json", "{}"),
                ("app/node_modules/pkg/package.json", "{}"),
                ("app/node_modules/pkg/index.js", ""),
                ("certificates/snake.pem", ""),
                ("hello.js", ""),
                ("notes.txt", ""),
            ],
        );
        let uploads = find_uploads(&root).expect("uploads");
        assert_eq!(
            names(&uploads, &root),
            ["certificates/snake.pem", "hello.js", "config.json"]
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn two_configurations_are_refused_before_anything_is_sent() {
        let root = tree("two", &[("a.json", "{}"), ("b.json", "{}"), ("c.js", "")]);
        match find_uploads(&root) {
            Err(UnitctlError::SeveralConfigurations { paths }) => {
                assert!(
                    paths.ends_with("a.json, ".to_string().as_str()) || paths.contains("a.json, "),
                    "{}",
                    paths
                );
                assert!(paths.ends_with("b.json"), "{}", paths);
            }
            other => panic!("expected SeveralConfigurations, got ok={}", other.is_ok()),
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_directory_with_nothing_to_send_says_so() {
        let root = tree("none", &[("README.md", "")]);
        assert!(matches!(find_uploads(&root), Err(UnitctlError::NothingToImport { .. })));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A file this command cannot place is refused by name.  It used to
    /// panic, which gave the operator a backtrace instead of the file name.
    #[test]
    fn an_unplaceable_file_is_refused_not_fatal() {
        let Err(error) = UploadFormat::try_from(&input("notes.txt")) else {
            panic!("an unplaceable file must be refused");
        };

        assert!(
            matches!(error, UnitctlError::UnknownInputFileType { .. }),
            "unexpected error: {}",
            error
        );
    }
}
