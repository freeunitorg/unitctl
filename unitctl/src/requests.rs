use super::inputfile::InputFile;
use super::UnitClient;
use super::UnitctlError;
use rustls_pki_types::pem;
use rustls_pki_types::pem::SectionKind;
use serde_json::Value;
use std::io::BufRead;
use std::io::Cursor;
use std::io::ErrorKind;

/// Send a configuration file to the unit server.
///
/// The reply is any JSON value: a part of the configuration can be an array,
/// a number or a string, not only an object.
///
/// The bytes go out as they were written.  unitctl used to parse the file
/// into a `serde_json::Map` and re-serialize it.  That
/// dropped an operator's duplicate member before the server could refuse it
/// (src/nxt_conf.c:1616) and re-spelled every number.  The server validates:
/// UTF-8 (src/nxt_conf_validation.c:1840), duplicates, and the schema.
pub fn send_config_deserialize_response(
    client: &UnitClient,
    method: &str,
    path: &str,
    input_file: &InputFile,
) -> Result<Value, UnitctlError> {
    let (mime_type, body) = input_file.to_config_body()?;

    upload(client, method, path, Some(&mime_type), &body)
}

/// Send an empty body to the unit server
pub fn send_empty_body_deserialize_response(
    client: &UnitClient,
    method: &str,
    path: &str,
) -> Result<Value, UnitctlError> {
    send_body_deserialize_response(client, method, path, None)
}

/// Check that a PEM bundle holds at least one certificate and one private
/// key, before anything is sent.
pub fn validate_pem(bytes: &[u8]) -> Result<(), UnitctlError> {
    validate_pem_items(read_pem_sections(&mut Cursor::new(bytes)))
}

/// Send a PEM bundle that validate_pem() accepted.
pub fn send_pem_deserialize_response(
    client: &UnitClient,
    method: &str,
    path: &str,
    bytes: Vec<u8>,
) -> Result<Value, UnitctlError> {
    upload(client, method, path, Some("application/x-pem-file"), &bytes)
}

/// What a PEM section counts as in the check below.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Certificate,
    PrivateKey,
    /// Known, but neither: a CRL, a public key, a CSR.
    Other,
}

/// `None` means the section is not one this check knows, and the caller
/// drops it.
fn section(kind: SectionKind) -> Option<Section> {
    match kind {
        SectionKind::Certificate => Some(Section::Certificate),
        SectionKind::EcPrivateKey | SectionKind::RsaPrivateKey | SectionKind::PrivateKey => Some(Section::PrivateKey),
        SectionKind::Crl | SectionKind::PublicKey | SectionKind::Csr => Some(Section::Other),
        // SectionKind is non-exhaustive.  A kind we do not name is dropped, so
        // a file that carries one is judged on its other sections alone.
        _ => None,
    }
}

/// Read every PEM section this check knows about.
///
/// Reading stops at the first error.  The caller reports that error, so
/// anything after it would not be looked at.
fn read_pem_sections(rd: &mut dyn BufRead) -> Vec<Result<Section, UnitctlError>> {
    let mut sections = Vec::new();

    loop {
        match pem::from_buf(rd) {
            Ok(Some((kind, _data))) => {
                if let Some(section) = section(kind) {
                    sections.push(Ok(section));
                }
            }
            Ok(None) => return sections,
            Err(error) => {
                sections.push(Err(pem_error(error)));
                return sections;
            }
        }
    }
}

/// Turn a PEM parse failure into the error unitctl reports.
fn pem_error(error: pem::Error) -> UnitctlError {
    match error {
        pem::Error::Io(source) => UnitctlError::IoError { source },
        other => UnitctlError::IoError {
            source: std::io::Error::new(ErrorKind::InvalidData, other.to_string()),
        },
    }
}

/// Validate the contents of a PEM file: at least one certificate and one
/// private key.
fn validate_pem_items(pem_items: Vec<Result<Section, UnitctlError>>) -> Result<(), UnitctlError> {
    let refuse = |message: &str| {
        Err(UnitctlError::CertificateError {
            message: message.to_string(),
        })
    };
    if pem_items.is_empty() {
        return refuse("No certificates found in file");
    }

    let (mut keys, mut certificates) = (0, 0);
    for item in pem_items {
        match item? {
            Section::PrivateKey => keys += 1,
            Section::Certificate => certificates += 1,
            Section::Other => {}
        }
    }

    if keys == 0 {
        return refuse("No private keys found in file");
    }
    if certificates == 0 {
        return refuse("No certificates found in file");
    }
    Ok(())
}

pub fn send_body_deserialize_response<RESPONSE: for<'de> serde::Deserialize<'de>>(
    client: &UnitClient,
    method: &str,
    path: &str,
    input_file: Option<&InputFile>,
) -> Result<RESPONSE, UnitctlError> {
    match input_file {
        Some(input) => {
            let body: Vec<u8> = input.try_into()?;
            upload(client, method, path, Some(&input.mime_type()), &body)
        }
        None => upload(client, method, path, None, b""),
    }
}

/// Read a document without decoding it.
///
/// A caller that will hand the document back to Unit needs the bytes Unit
/// sent: a configuration can hold bytes that no Rust `String` carries, so
/// anything routed through `serde_json` on the way out would return something
/// other than what it was shown.
pub fn send_empty_body_read_bytes(client: &UnitClient, method: &str, path: &str) -> Result<Vec<u8>, UnitctlError> {
    client
        .send_request_and_collect_body(method, path, None, b"")
        .map_err(|e| UnitctlError::UnitClientError { source: e })
}

fn upload<RESPONSE: for<'de> serde::Deserialize<'de>>(
    client: &UnitClient,
    method: &str,
    path: &str,
    mime_type: Option<&str>,
    body: &[u8],
) -> Result<RESPONSE, UnitctlError> {
    client
        .send_request_and_deserialize_response(method, path, mime_type, body)
        .map_err(|e| UnitctlError::UnitClientError { source: e })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CERT: &str = "-----BEGIN CERTIFICATE-----\nAQID\n-----END CERTIFICATE-----\n";
    const PKCS8_KEY: &str = "-----BEGIN PRIVATE KEY-----\nAQID\n-----END PRIVATE KEY-----\n";
    const RSA_KEY: &str = "-----BEGIN RSA PRIVATE KEY-----\nAQID\n-----END RSA PRIVATE KEY-----\n";
    const EC_KEY: &str = "-----BEGIN EC PRIVATE KEY-----\nAQID\n-----END EC PRIVATE KEY-----\n";
    const PUBLIC_KEY: &str = "-----BEGIN PUBLIC KEY-----\nAQID\n-----END PUBLIC KEY-----\n";
    const ECH_CONFIG: &str = "-----BEGIN ECHCONFIG-----\nAQID\n-----END ECHCONFIG-----\n";

    /// Run the check a PEM upload goes through before it is sent.
    fn validate(pem: &str) -> Result<(), UnitctlError> {
        validate_pem(pem.as_bytes())
    }

    fn error_message(pem: &str) -> String {
        match validate(pem) {
            Err(UnitctlError::CertificateError { message }) => message,
            other => panic!("expected a certificate error, got {:?}", other.is_ok()),
        }
    }

    /// A part of the configuration can be a string, a number or an array.
    #[test]
    fn a_reply_that_is_not_an_object_is_read() {
        let (socket, _) = crate::fake_unitd::start();
        let reply =
            send_empty_body_deserialize_response(&UnitClient::new(socket), "GET", "/config/applications/blog/type")
                .expect("a string reply");
        assert_eq!(reply, Value::String("python".into()));
    }

    #[test]
    fn accepts_a_certificate_with_a_key() {
        validate(&format!("{}{}", CERT, PKCS8_KEY)).unwrap();
        validate(&format!("{}{}", CERT, RSA_KEY)).unwrap();
        validate(&format!("{}{}", CERT, EC_KEY)).unwrap();
    }

    #[test]
    fn accepts_a_chain_of_certificates_with_one_key() {
        validate(&format!("{}{}{}", CERT, CERT, PKCS8_KEY)).unwrap();
    }

    #[test]
    fn rejects_a_certificate_with_no_key() {
        assert_eq!(error_message(CERT), "No private keys found in file");
    }

    #[test]
    fn rejects_a_key_with_no_certificate() {
        assert_eq!(error_message(PKCS8_KEY), "No certificates found in file");
    }

    #[test]
    fn rejects_a_file_with_no_pem_section() {
        assert_eq!(error_message(""), "No certificates found in file");
        assert_eq!(error_message("not a pem file\n"), "No certificates found in file");
    }

    /// A public key is not a private key, so it cannot stand in for one.
    #[test]
    fn rejects_a_public_key_as_the_key() {
        assert_eq!(
            error_message(&format!("{}{}", CERT, PUBLIC_KEY)),
            "No private keys found in file"
        );
    }

    /// A section this check does not name is dropped, so the file is judged on
    /// its other sections.
    #[test]
    fn ignores_a_section_it_does_not_name() {
        validate(&format!("{}{}{}", CERT, ECH_CONFIG, PKCS8_KEY)).unwrap();
        assert_eq!(error_message(ECH_CONFIG), "No certificates found in file");
    }

    #[test]
    fn rejects_a_section_with_no_end_marker() {
        let truncated = "-----BEGIN CERTIFICATE-----\nAQID\n";
        match validate(truncated) {
            Err(UnitctlError::IoError { source }) => {
                assert_eq!(source.kind(), ErrorKind::InvalidData);
            }
            other => panic!("expected an IO error, got ok={}", other.is_ok()),
        }
    }
}
