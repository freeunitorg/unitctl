use crate::inputfile::InputFile;
use crate::unitctl::UnitCtl;
use crate::unitctl_error::UnitctlError;
use crate::{requests, wait};
use std::path::{Path, PathBuf};
use unit_client_rs::unit_client::{encode_path_segment, UnitClient, UnitSerializableMap};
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

pub fn cmd(cli: &UnitCtl, directory: &PathBuf) -> Result<(), UnitctlError> {
    if !directory.exists() {
        return Err(UnitctlError::PathNotFound {
            path: directory.to_string_lossy().into(),
        });
    }

    // Decide what to send before anything is sent.
    let uploads = find_uploads(directory)?;

    let clients: Vec<_> = wait::wait_for_sockets(cli)?
        .into_iter()
        .map(|sock| UnitClient::new(sock))
        .collect();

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
        .filter_map(Result::ok)
        .filter(|e| !e.file_type().is_dir())
    {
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
            // Check the bundle before the stored one is deleted, so a bad
            // file does not leave the server without a certificate.
            let bytes: Vec<u8> = (&input_file).try_into()?;
            requests::validate_pem(&bytes)?;
            replace(client, upload_path.as_str())?;
            requests::send_pem_deserialize_response(client, "PUT", upload_path.as_str(), bytes).map(|_| ())
        })(),
        UploadFormat::Javascript => (|| {
            replace(client, upload_path.as_str())?;
            requests::send_body_deserialize_response::<UnitSerializableMap>(
                client,
                "PUT",
                upload_path.as_str(),
                Some(&input_file),
            )
            .map(|_| ())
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

/// A stored certificate or module cannot be overwritten, so the old one is
/// deleted first.  Deleting one that is not there, or one that is in use, is
/// left to the PUT that follows to report.
fn replace(client: &UnitClient, path: &str) -> Result<(), UnitctlError> {
    let _ = requests::send_empty_body_deserialize_response(client, "DELETE", path);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(name: &str) -> InputFile {
        InputFile::from(Path::new(name))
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
