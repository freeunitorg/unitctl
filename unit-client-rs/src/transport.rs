//! The connection a request travels on: a Unix domain socket, a TCP socket,
//! or TLS over a TCP socket for an "https://" control address.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

#[cfg(feature = "tls")]
use std::sync::Arc;

use crate::control_socket_address::ControlSocket;

/// The socket under a connection.
enum Stream {
    Unix(UnixStream),
    Tcp(TcpStream),
    #[cfg(feature = "tls")]
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

/// A connected socket that requests are written to and responses read from.
///
/// With a deadline, every read and write gives up when it passes, however
/// the peer spreads its bytes: one byte every half second cannot hold a
/// request open past it.  A socket timeout alone bounds each read, not the
/// request.
pub struct Connection {
    stream: Stream,
    deadline: Option<Instant>,
}

impl Read for Connection {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.arm()?;
        match &mut self.stream {
            Stream::Unix(stream) => stream.read(buf),
            Stream::Tcp(stream) => stream.read(buf),
            #[cfg(feature = "tls")]
            Stream::Tls(stream) => stream.read(buf),
        }
    }
}

impl Write for Connection {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.arm()?;
        match &mut self.stream {
            Stream::Unix(stream) => stream.write(buf),
            Stream::Tcp(stream) => stream.write(buf),
            #[cfg(feature = "tls")]
            Stream::Tls(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.arm()?;
        match &mut self.stream {
            Stream::Unix(stream) => stream.flush(),
            Stream::Tcp(stream) => stream.flush(),
            #[cfg(feature = "tls")]
            Stream::Tls(stream) => stream.flush(),
        }
    }
}

impl Connection {
    fn new(stream: Stream) -> Self {
        Connection { stream, deadline: None }
    }

    /// Before a read or a write: the socket timeout becomes the time left
    /// to the deadline, or the call fails with ErrorKind::TimedOut when
    /// none is left.
    fn arm(&self) -> io::Result<()> {
        let Some(deadline) = self.deadline else {
            return Ok(());
        };
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the deadline of the request passed",
            ));
        }
        self.set_timeout(Some(left))
    }

    /// Makes each read and write on the connection give up after `timeout`
    /// instead of blocking for good.  The read or write then fails with
    /// ErrorKind::WouldBlock or ErrorKind::TimedOut, depending on the
    /// system.  None blocks, as a new socket does.
    fn set_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match &self.stream {
            Stream::Unix(stream) => {
                stream.set_read_timeout(timeout)?;
                stream.set_write_timeout(timeout)
            }
            Stream::Tcp(stream) => {
                stream.set_read_timeout(timeout)?;
                stream.set_write_timeout(timeout)
            }
            #[cfg(feature = "tls")]
            Stream::Tls(stream) => {
                stream.sock.set_read_timeout(timeout)?;
                stream.sock.set_write_timeout(timeout)
            }
        }
    }
}

/// Connects to a Unix domain socket at a path in the file system.
pub fn connect_unix(path: &Path) -> io::Result<Connection> {
    UnixStream::connect(path).map(|stream| Connection::new(Stream::Unix(stream)))
}

/// Connects to a name in the abstract namespace.  "@name" would be a file
/// name in the current directory.
#[cfg(target_os = "linux")]
fn connect_abstract(name: &str) -> io::Result<Connection> {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::SocketAddr;

    let address = SocketAddr::from_abstract_name(name.as_bytes())?;
    UnixStream::connect_addr(&address).map(|stream| Connection::new(Stream::Unix(stream)))
}

#[cfg(not(target_os = "linux"))]
fn connect_abstract(_name: &str) -> io::Result<Connection> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "abstract unix sockets are supported on Linux only",
    ))
}

/// Connects to a control socket.
///
/// With a timeout, the TCP connect, the TLS handshake and every read and
/// write after it share one deadline: the request is done within the
/// timeout or fails.  The TLS handshake is made by the first
/// read or write, so it is bounded too.  Name resolution and a connect to a
/// Unix socket are not bounded: the latter blocks only while the listen
/// queue is full.  A zero timeout is the same as none.
pub fn connect(control_socket: &ControlSocket, timeout: Option<Duration>) -> io::Result<Connection> {
    let timeout = timeout.filter(|timeout| !timeout.is_zero());
    let deadline = timeout.map(|timeout| Instant::now() + timeout);

    let mut connection = match control_socket {
        ControlSocket::UnixLocalAbstractSocket(name) => connect_abstract(name)?,
        ControlSocket::UnixLocalSocket(path) => connect_unix(path)?,
        ControlSocket::TcpSocket(uri) => {
            let host = uri.host().unwrap_or_default();
            let port = uri.port_u16().unwrap_or(80);
            // http::Uri keeps the brackets of an IPv6 literal, and neither
            // the resolver nor a TLS server name takes them.
            let bare_host = host.trim_start_matches('[').trim_end_matches(']');
            let stream = connect_tcp(bare_host, port, deadline)?;

            match uri.scheme_str() {
                #[cfg(feature = "tls")]
                Some("https") => tls(bare_host, stream)?,
                _ => Connection::new(Stream::Tcp(stream)),
            }
        }
    };

    connection.deadline = deadline;
    connection.arm()?;
    Ok(connection)
}

/// Connects a TCP socket.  The addresses the host resolves to are tried in
/// turn, as TcpStream::connect tries them.  With a deadline, each gets its
/// share of the time left, so one that does not answer leaves time for the
/// next.
fn connect_tcp(host: &str, port: u16, deadline: Option<Instant>) -> io::Result<TcpStream> {
    let Some(deadline) = deadline else {
        return TcpStream::connect((host, port));
    };

    let mut last_error = None;
    let addresses: Vec<_> = (host, port).to_socket_addrs()?.collect();
    for (index, address) in addresses.iter().enumerate() {
        let left = deadline.saturating_duration_since(Instant::now());
        let share = left / u32::try_from(addresses.len() - index).unwrap_or(u32::MAX);
        if share.is_zero() {
            last_error = Some(io::Error::from(io::ErrorKind::TimedOut));
            break;
        }
        match TcpStream::connect_timeout(address, share) {
            Ok(stream) => return Ok(stream),
            Err(error) => last_error = Some(error),
        }
    }

    Err(last_error.unwrap_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "could not resolve to any addresses")))
}

/// Wraps a TCP stream in TLS.  The roots are the system's, as
/// rustls-native-certs finds them, or the webpki roots if it finds none: the
/// choice hyper-rustls made for unitctl before.
#[cfg(feature = "tls")]
fn tls(host: &str, stream: TcpStream) -> io::Result<Connection> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    if roots.is_empty() {
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    }

    let mut config = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    // The control API speaks HTTP/1.1 only.
    config.alpn_protocols = vec![b"http/1.1".to_vec()];

    let server_name = rustls::pki_types::ServerName::try_from(host.to_string())
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let connection = rustls::ClientConnection::new(Arc::new(config), server_name).map_err(io::Error::other)?;

    Ok(Connection::new(Stream::Tls(Box::new(rustls::StreamOwned::new(
        connection, stream,
    )))))
}
