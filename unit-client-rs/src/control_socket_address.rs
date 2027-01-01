use crate::control_socket_address::ControlSocket::{TcpSocket, UnixLocalAbstractSocket, UnixLocalSocket};
use crate::unit_client::UnitClientError;
use http::uri::{Authority, PathAndQuery};
use http::Uri;
use std::fmt::{Display, Formatter};
use std::fs;
use std::os::unix::fs::FileTypeExt;
use std::path::{PathBuf, MAIN_SEPARATOR};

type AbstractSocketName = String;
type UnixSocketPath = PathBuf;

#[derive(Debug, Clone)]
pub enum ControlSocket {
    UnixLocalAbstractSocket(AbstractSocketName),
    UnixLocalSocket(UnixSocketPath),
    TcpSocket(Uri),
}

impl Display for ControlSocket {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            UnixLocalAbstractSocket(name) => f.write_fmt(format_args!("unix:@{}", name)),
            UnixLocalSocket(path) => f.write_fmt(format_args!("unix:{}", path.to_string_lossy())),
            TcpSocket(uri) => uri.fmt(f),
        }
    }
}

impl From<ControlSocket> for PathBuf {
    fn from(val: ControlSocket) -> Self {
        match val {
            UnixLocalAbstractSocket(socket_name) => PathBuf::from(format!("@{}", socket_name)),
            UnixLocalSocket(socket_path) => socket_path,
            TcpSocket(_) => PathBuf::default(),
        }
    }
}

impl TryFrom<String> for ControlSocket {
    type Error = UnitClientError;

    fn try_from(socket_address: String) -> Result<Self, Self::Error> {
        ControlSocket::parse_address(socket_address.as_str())
    }
}

impl TryFrom<&str> for ControlSocket {
    type Error = UnitClientError;

    fn try_from(socket_address: &str) -> Result<Self, Self::Error> {
        ControlSocket::parse_address(socket_address)
    }
}

impl ControlSocket {
    /// Builds a TCP control socket from an already parsed URI.
    #[cfg(feature = "tls")]
    fn tcp_socket(uri: Uri) -> Result<Self, UnitClientError> {
        Ok(TcpSocket(uri))
    }

    /// Without the "tls" feature there is no HTTPS connector, so refuse the
    /// address here.  A plain HTTP connector would otherwise be handed an
    /// "https://" URI and fail later with an unrelated message.
    #[cfg(not(feature = "tls"))]
    fn tcp_socket(uri: Uri) -> Result<Self, UnitClientError> {
        if uri.scheme_str() == Some("https") {
            return Err(UnitClientError::TcpSocketAddressParseError {
                message: "https needs the \"tls\" feature, which this build does not have".to_string(),
                control_socket_address: uri.to_string(),
            });
        }
        Ok(TcpSocket(uri))
    }

    pub fn validate_http_address(uri: Uri) -> Result<(), UnitClientError> {
        let http_address = uri.to_string();
        if uri.authority().is_none() {
            return Err(UnitClientError::TcpSocketAddressParseError {
                message: "No authority found in socket address".to_string(),
                control_socket_address: http_address,
            });
        }
        if uri.port_u16().is_none() {
            return Err(UnitClientError::TcpSocketAddressNoPortError {
                control_socket_address: http_address,
            });
        }
        if !(uri.path().is_empty() || uri.path().eq("/")) {
            return Err(UnitClientError::TcpSocketAddressParseError {
                message: format!("Path is not empty or is not / [path={}]", uri.path()),
                control_socket_address: http_address,
            });
        }

        Ok(())
    }

    pub fn validate_unix_address(socket: PathBuf) -> Result<(), UnitClientError> {
        if !socket.exists() {
            return Err(UnitClientError::UnixSocketNotFound {
                control_socket_address: socket.to_string_lossy().to_string(),
            });
        }
        let metadata = fs::metadata(&socket).map_err(|error| UnitClientError::UnixSocketAddressError {
            source: error,
            control_socket_address: socket.to_string_lossy().to_string(),
        })?;
        let file_type = metadata.file_type();
        if !file_type.is_socket() {
            return Err(UnitClientError::UnixSocketAddressError {
                source: std::io::Error::other("Control socket path is not a socket"),
                control_socket_address: socket.to_string_lossy().to_string(),
            });
        }

        Ok(())
    }

    /// An abstract name has no file to look at.  Connect to it instead: the
    /// kernel refuses the connection when nothing is bound to the name.
    #[cfg(target_os = "linux")]
    pub fn validate_abstract_address(name: &str) -> Result<(), UnitClientError> {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::net::{SocketAddr, UnixStream};

        let control_socket_address = format!("@{}", name);
        let address = SocketAddr::from_abstract_name(name.as_bytes()).map_err(|error| {
            UnitClientError::UnixSocketAddressError {
                source: error,
                control_socket_address: control_socket_address.clone(),
            }
        })?;

        match UnixStream::connect_addr(&address) {
            Ok(_) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
                Err(UnitClientError::UnixSocketNotFound { control_socket_address })
            }
            Err(error) => Err(UnitClientError::UnixSocketAddressError {
                source: error,
                control_socket_address,
            }),
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub fn validate_abstract_address(name: &str) -> Result<(), UnitClientError> {
        Err(UnitClientError::UnixSocketAddressError {
            source: std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "abstract unix sockets are supported on Linux only",
            ),
            control_socket_address: format!("@{}", name),
        })
    }

    pub fn validate(&self) -> Result<Self, UnitClientError> {
        match self {
            UnixLocalAbstractSocket(socket_name) => Self::validate_abstract_address(socket_name),
            UnixLocalSocket(socket_path) => Self::validate_unix_address(socket_path.clone()),
            TcpSocket(socket_uri) => Self::validate_http_address(socket_uri.clone()),
        }
        .map(|_| self.to_owned())
    }

    fn normalize_and_parse_http_address(http_address: String) -> Result<Uri, UnitClientError> {
        // Convert *:1 style network addresses to URI format
        let address = if http_address.starts_with("*:") {
            http_address.replacen("*:", "http://127.0.0.1:", 1)
        // Add scheme if not present
        } else if !(http_address.starts_with("http://") || http_address.starts_with("https://")) {
            format!("http://{}", http_address)
        } else {
            http_address.to_owned()
        };

        let is_https = address.starts_with("https://");

        let parsed_uri =
            Uri::try_from(address.as_str()).map_err(|error| UnitClientError::TcpSocketAddressUriError {
                source: error,
                control_socket_address: address,
            })?;
        let authority = parsed_uri.authority().expect("Authority should not be None");
        let refuse = |message: &str| UnitClientError::TcpSocketAddressParseError {
            message: message.to_string(),
            control_socket_address: http_address.clone(),
        };
        // The http crate reads a port it cannot parse, such as 99999, as no
        // port at all, which would become port 80 below.
        let port_text = authority
            .as_str()
            .rsplit_once(':')
            .map(|(_, port)| port)
            .filter(|port| !port.contains(']'));
        if port_text.is_some() && authority.port_u16().is_none() {
            return Err(refuse("the port is not a number from 1 to 65535"));
        }
        if authority.port_u16() == Some(0) {
            return Err(refuse("the port is not a number from 1 to 65535"));
        }
        if authority.as_str().contains('@') {
            return Err(refuse("a control address takes no user name or password"));
        }
        // unitctl sends its own request paths; a prefix such as
        // http://host:8080/unit would be dropped without a word.
        if !matches!(parsed_uri.path(), "" | "/") || parsed_uri.query().is_some() {
            return Err(refuse("a control address takes no path or query"));
        }
        let expected_port = if is_https { 443 } else { 80 };
        let normalized_authority = match authority.port_u16() {
            Some(_) => authority.to_owned(),
            None => {
                let host = format!("{}:{}", authority.host(), expected_port);
                Authority::try_from(host.as_str()).expect("Authority should be valid")
            }
        };

        let normalized_uri = Uri::builder()
            .scheme(parsed_uri.scheme_str().expect("Scheme should not be None"))
            .authority(normalized_authority)
            // http 1.4.1+ rejects PathAndQuery::from_static("") ("static str is
            // not valid path"); "/" yields the same normalized "host:port/" URI.
            .path_and_query(PathAndQuery::from_static("/"))
            .build()
            .map_err(|error| UnitClientError::TcpSocketAddressParseError {
                message: error.to_string(),
                control_socket_address: http_address.clone(),
            })?;

        Ok(normalized_uri)
    }

    /// Parses a control address: "unix:PATH", "unix://PATH", "unix:@NAME"
    /// or "@NAME" for the abstract namespace, an absolute or "./" path, or
    /// a TCP address with an optional http:// or https:// scheme.
    pub fn parse_address<S: Into<String>>(socket_address: S) -> Result<Self, UnitClientError> {
        let address: String = socket_address.into();

        let unix = address
            .strip_prefix("unix://")
            .or_else(|| address.strip_prefix("unix:"))
            .or_else(|| address.starts_with('@').then_some(address.as_str()));
        if let Some(rest) = unix {
            return Ok(match rest.strip_prefix('@') {
                Some(name) => UnixLocalAbstractSocket(name.to_string()),
                None => UnixLocalSocket(PathBuf::from(rest)),
            });
        }

        /* Sockets on Windows are not supported, so there is no need to check
         * if the socket address is a valid path, so we can do this shortcut
         * here to see if a path was specified without a unix: prefix. */
        if address.starts_with(MAIN_SEPARATOR) || address.starts_with("./") || address.starts_with("../") {
            return Ok(UnixLocalSocket(PathBuf::from(address)));
        }

        let uri = Self::normalize_and_parse_http_address(address)?;
        Self::tcp_socket(uri)
    }

    pub fn is_local_socket(&self) -> bool {
        match self {
            UnixLocalAbstractSocket(_) | UnixLocalSocket(_) => true,
            TcpSocket(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::distr::{Alphanumeric, SampleString};
    use std::env::temp_dir;
    use std::fmt::Display;
    use std::io;
    use std::os::unix::net::UnixListener;

    struct TempSocket {
        socket_path: PathBuf,
        _listener: UnixListener,
    }

    impl TempSocket {
        fn shutdown(&mut self) -> io::Result<()> {
            // An abstract name has no file to remove.
            if self.socket_path.to_string_lossy().starts_with('@') {
                return Ok(());
            }
            fs::remove_file(&self.socket_path)
        }
    }

    impl Display for TempSocket {
        fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
            write!(f, "unix:{}", self.socket_path.to_string_lossy())
        }
    }

    impl Drop for TempSocket {
        fn drop(&mut self) {
            self.shutdown()
                .unwrap_or_else(|_| panic!("Unable to shutdown socket {}", self.socket_path.to_string_lossy()));
        }
    }

    #[test]
    fn will_error_with_nonexistent_unix_socket() {
        let socket_address = "unix:/tmp/some_random_filename_that_doesnt_exist.sock";
        let control_socket =
            ControlSocket::try_from(socket_address).expect("No error should be returned until validate() is called");
        assert!(control_socket.is_local_socket(), "Not parsed as a local socket");
        assert!(control_socket.validate().is_err(), "Socket should not be valid");
    }

    #[test]
    fn can_parse_socket_with_prefix() {
        let temp_socket = create_file_socket().expect("Unable to create socket");
        let control_socket = ControlSocket::try_from(temp_socket.to_string()).expect("Error parsing good socket path");
        assert!(control_socket.is_local_socket(), "Not parsed as a local socket");
        if let Err(e) = control_socket.validate() {
            panic!("Socket should be valid: {}", e);
        }
    }

    #[test]
    fn can_parse_socket_without_prefix() {
        let temp_socket = create_file_socket().expect("Unable to create socket");
        let control_socket = ControlSocket::try_from(temp_socket.socket_path.to_string_lossy().to_string())
            .expect("Error parsing good socket path");
        assert!(control_socket.is_local_socket(), "Not parsed as a local socket");
        if let Err(e) = control_socket.validate() {
            panic!("Socket should be valid: {}", e);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn can_parse_abstract_socket() {
        let temp_socket = create_abstract_socket().expect("Unable to create socket");
        let control_socket = ControlSocket::try_from(temp_socket.to_string()).expect("Error parsing good socket path");
        assert!(control_socket.is_local_socket(), "Not parsed as a local socket");
        if let Err(e) = control_socket.validate() {
            panic!("Socket should be valid: {}", e);
        }
    }

    #[test]
    fn a_unix_uri_names_a_path_or_an_abstract_name() {
        match ControlSocket::parse_address("unix:///run/unit/control.sock") {
            Ok(UnixLocalSocket(path)) => assert_eq!(path, PathBuf::from("/run/unit/control.sock")),
            other => panic!("expected a Unix socket, got {:?}", other.map(|s| s.to_string())),
        }
        match ControlSocket::parse_address("unix://@unit") {
            Ok(UnixLocalAbstractSocket(name)) => assert_eq!(name, "unit"),
            other => panic!("expected an abstract socket, got {:?}", other.map(|s| s.to_string())),
        }
    }

    #[test]
    fn can_normalize_good_http_socket_addresses() {
        let valid_socket_addresses = vec![
            "http://127.0.0.1:8080",
            "https://127.0.0.1:8080",
            "http://127.0.0.1:8080/",
            "127.0.0.1:8080",
            "http://0.0.0.0:8080",
            "https://0.0.0.0:8080",
            "http://0.0.0.0:8080/",
            "0.0.0.0:8080",
            "http://localhost:8080",
            "https://localhost:8080",
            "http://localhost:8080/",
            "localhost:8080",
            "http://[::1]:8080",
            "https://[::1]:8080",
            "http://[::1]:8080/",
            "[::1]:8080",
            "http://[0000:0000:0000:0000:0000:0000:0000:0000]:8080",
            "https://[0000:0000:0000:0000:0000:0000:0000:0000]:8080",
            "http://[0000:0000:0000:0000:0000:0000:0000:0000]:8080/",
            "[0000:0000:0000:0000:0000:0000:0000:0000]:8080",
        ];
        for socket_address in valid_socket_addresses {
            // A build without the "tls" feature refuses https; see
            // refuses_https_without_the_tls_feature below.
            if cfg!(not(feature = "tls")) && socket_address.starts_with("https://") {
                continue;
            }

            let mut expected = if socket_address.starts_with("http") {
                socket_address.to_string().trim_end_matches('/').to_string()
            } else {
                format!("http://{}", socket_address).trim_end_matches('/').to_string()
            };
            expected.push('/');

            let control_socket = ControlSocket::try_from(socket_address).expect("Error parsing good socket path");
            assert!(!control_socket.is_local_socket(), "Not parsed as a local socket");
            if let Err(e) = control_socket.validate() {
                panic!("Socket should be valid: {}", e);
            }
        }
    }

    #[test]
    fn refuses_addresses_it_would_change() {
        for (address, reason) in [
            ("127.0.0.1:99999", "the port is not a number from 1 to 65535"),
            ("127.0.0.1:0", "the port is not a number from 1 to 65535"),
            ("http://[::1]:70000", "the port is not a number from 1 to 65535"),
            ("localhost:http", "the port is not a number from 1 to 65535"),
            (
                "http://user:secret@127.0.0.1:8080",
                "a control address takes no user name or password",
            ),
            ("http://127.0.0.1:8080/unit", "a control address takes no path or query"),
            ("http://127.0.0.1:8080/?a=b", "a control address takes no path or query"),
        ] {
            match ControlSocket::parse_address(address) {
                Err(UnitClientError::TcpSocketAddressParseError { message, .. }) => {
                    assert_eq!(message, reason, "{}", address)
                }
                other => panic!("{} should be refused, got {:?}", address, other.map(|s| s.to_string())),
            }
        }
    }

    #[test]
    fn a_relative_path_is_a_unix_socket() {
        for address in ["./control.sock", "../run/control.sock"] {
            match ControlSocket::parse_address(address) {
                Ok(UnixLocalSocket(path)) => assert_eq!(path, PathBuf::from(address)),
                other => panic!(
                    "{} should be a Unix socket, got {:?}",
                    address,
                    other.map(|s| s.to_string())
                ),
            }
        }
    }

    #[test]
    fn can_normalize_wildcard_http_socket_address() {
        let socket_address = "*:8080";
        let expected = "http://127.0.0.1:8080/";
        let normalized_result = ControlSocket::normalize_and_parse_http_address(socket_address.to_string());
        let normalized = normalized_result
            .expect("Unable to normalize socket address")
            .to_string();
        assert_eq!(normalized, expected);
    }

    #[test]
    fn can_normalize_http_socket_address_with_no_port() {
        let socket_address = "http://localhost";
        let expected = "http://localhost:80/";
        let normalized_result = ControlSocket::normalize_and_parse_http_address(socket_address.to_string());
        let normalized = normalized_result
            .expect("Unable to normalize socket address")
            .to_string();
        assert_eq!(normalized, expected);
    }

    #[test]
    fn can_normalize_https_socket_address_with_no_port() {
        let socket_address = "https://localhost";
        let expected = "https://localhost:443/";
        let normalized_result = ControlSocket::normalize_and_parse_http_address(socket_address.to_string());
        let normalized = normalized_result
            .expect("Unable to normalize socket address")
            .to_string();
        assert_eq!(normalized, expected);
    }

    #[cfg(feature = "tls")]
    #[test]
    fn accepts_https_with_the_tls_feature() {
        let control_socket = ControlSocket::try_from("https://localhost:8443").expect("https should be accepted");
        assert_eq!(control_socket.to_string(), "https://localhost:8443/");
    }

    #[cfg(not(feature = "tls"))]
    #[test]
    fn refuses_https_without_the_tls_feature() {
        let error = ControlSocket::try_from("https://localhost:8443").expect_err("https should be refused");
        assert_eq!(
            error.to_string(),
            "Invalid TCP socket address [control_socket_address=https://localhost:8443/]: \
             https needs the \"tls\" feature, which this build does not have"
        );
    }

    #[test]
    fn can_parse_http_addresses() {
        let valid_socket_addresses = vec![
            "http://127.0.0.1:8080",
            "https://127.0.0.1:8080",
            "http://127.0.0.1:8080/",
            "127.0.0.1:8080",
            "http://0.0.0.0:8080",
            "https://0.0.0.0:8080",
            "http://0.0.0.0:8080/",
            "0.0.0.0:8080",
            "http://localhost:8080",
            "https://localhost:8080",
            "http://localhost:8080/",
            "localhost:8080",
            "http://[::1]:8080",
            "https://[::1]:8080",
            "http://[::1]:8080/",
            "[::1]:8080",
            "http://[0000:0000:0000:0000:0000:0000:0000:0000]:8080",
            "https://[0000:0000:0000:0000:0000:0000:0000:0000]:8080",
            "http://[0000:0000:0000:0000:0000:0000:0000:0000]:8080/",
            "[0000:0000:0000:0000:0000:0000:0000:0000]:8080",
        ];
        for socket_address in valid_socket_addresses {
            let mut expected = if socket_address.starts_with("http") {
                socket_address.to_string().trim_end_matches('/').to_string()
            } else {
                format!("http://{}", socket_address).trim_end_matches('/').to_string()
            };
            expected.push('/');

            let normalized = ControlSocket::normalize_and_parse_http_address(socket_address.to_string())
                .expect("Unable to normalize socket address")
                .to_string();
            assert_eq!(normalized, expected);
        }
    }

    fn create_file_socket() -> Result<TempSocket, io::Error> {
        let random = Alphanumeric.sample_string(&mut rand::rng(), 10);
        let socket_name = format!("unit-client-socket-test-{}.sock", random);
        let socket_path = temp_dir().join(socket_name);
        let listener = UnixListener::bind(&socket_path)?;
        Ok(TempSocket {
            socket_path,
            _listener: listener,
        })
    }

    /// Binds a name in the abstract namespace.  The socket_path keeps the
    /// "@name" spelling that users type.  No file is made.
    #[cfg(target_os = "linux")]
    fn create_abstract_socket() -> Result<TempSocket, io::Error> {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::net::SocketAddr;

        let random = Alphanumeric.sample_string(&mut rand::rng(), 10);
        let socket_name = format!("unit-client-socket-test-{}.sock", random);
        let address = SocketAddr::from_abstract_name(socket_name.as_bytes())?;
        let listener = UnixListener::bind_addr(&address)?;
        Ok(TempSocket {
            socket_path: PathBuf::from(format!("@{}", socket_name)),
            _listener: listener,
        })
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn will_error_with_nonexistent_abstract_socket() {
        let random = Alphanumeric.sample_string(&mut rand::rng(), 10);
        let control_socket = ControlSocket::try_from(format!("unix:@unit-client-missing-{}", random))
            .expect("No error should be returned until validate() is called");
        match control_socket.validate() {
            Err(UnitClientError::UnixSocketNotFound { .. }) => {}
            other => panic!("expected UnixSocketNotFound, got {:?}", other),
        }
    }
}
