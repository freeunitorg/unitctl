use crate::unitctl::UnitCtl;
use crate::unitctl_error::{ControlSocketErrorKind, UnitctlError};
use std::time::Duration;
use unit_client_rs::control_socket_address::ControlSocket;
use unit_client_rs::unit_client::{UnitClient, UnitClientError};
use unit_client_rs::unitd_instance::UnitdInstance;

/// What a command needs from the server it talks to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SocketUse {
    /// The control API: reading or changing the configuration.
    Control,
    /// Only GET /status.  The read-only status socket of FreeUnit 1.38
    /// ("unitd --status ADDRESS") serves it, so a discovered status socket is
    /// preferred: it cannot change anything, and it is there when unitd runs
    /// with "--control none".  Without one, as on 1.37, the control socket
    /// serves it.
    Status,
}

/// Waits for the control socket of each server to become available, as
/// wait_for_sockets_for() says.
pub fn wait_for_sockets(cli: &UnitCtl) -> Result<Vec<ControlSocket>, UnitctlError> {
    wait_for_sockets_for(cli, SocketUse::Control)
}

/// Waits for a socket that serves GET /status: the status socket of a
/// discovered unitd when it has one, else its control socket.
pub fn wait_for_status_sockets(cli: &UnitCtl) -> Result<Vec<ControlSocket>, UnitctlError> {
    wait_for_sockets_for(cli, SocketUse::Status)
}

/// Waits for a socket to become available. Availability is tested by attempting to access the
/// status endpoint through the socket. When socket is available, ControlSocket instance
/// is returned.  The addresses given with -s are used as they are; without
/// them the one running unitd is found and `socket_use` picks its socket.
pub fn wait_for_sockets_for(cli: &UnitCtl, socket_use: SocketUse) -> Result<Vec<ControlSocket>, UnitctlError> {
    let socks: Vec<ControlSocket>;
    match &cli.control_socket_addresses {
        None => {
            socks = vec![find_socket_address_from_instance(socket_use)?];
        }
        Some(s) => socks = s.clone(),
    }

    let mut mapped = vec![];
    for addr in socks {
        if cli.wait_time_seconds.is_none() {
            mapped.push(addr.to_owned().validate()?);
            continue;
        }

        let wait_time =
            Duration::from_secs(cli.wait_time_seconds.expect("wait_time_option default was not applied") as u64);
        let max_tries = cli.wait_max_tries.expect("max_tries_option default was not applied");

        let mut attempt = 0;
        while attempt < max_tries {
            if attempt > 0 {
                eprintln!(
                    "Waiting for {}s control socket to be available try {}/{}...",
                    wait_time.as_secs(),
                    attempt + 1,
                    max_tries
                );
                std::thread::sleep(wait_time);
            }

            attempt += 1;

            let res = addr.to_owned().validate();
            if res.is_err() {
                let err = res.map_err(|error| match error {
                    UnitClientError::UnixSocketNotFound { .. } => UnitctlError::ControlSocketError {
                        kind: ControlSocketErrorKind::NotFound,
                        message: format!("{}", error),
                    },
                    UnitClientError::SocketPermissionsError { .. } => UnitctlError::ControlSocketError {
                        kind: ControlSocketErrorKind::Permissions,
                        message: format!("{}", error),
                    },
                    UnitClientError::TcpSocketAddressUriError { .. }
                    | UnitClientError::TcpSocketAddressNoPortError { .. }
                    | UnitClientError::TcpSocketAddressParseError { .. } => UnitctlError::ControlSocketError {
                        kind: ControlSocketErrorKind::Parse,
                        message: format!("{}", error),
                    },
                    _ => UnitctlError::ControlSocketError {
                        kind: ControlSocketErrorKind::General,
                        message: format!("{}", error),
                    },
                });
                if err.as_ref().is_err_and(|e| e.retryable()) {
                    continue;
                } else {
                    return Err(err.expect_err("impossible error condition"));
                }
            } else {
                let sock = res.unwrap();
                // A stopped controller accepts the connection into the
                // backlog and never answers.  Bound each attempt by the
                // interval between attempts, so the loop goes on.
                let attempt_time = wait_time.max(Duration::from_secs(1));
                if let Err(e) = UnitClient::new(sock.clone()).with_timeout(attempt_time).status() {
                    eprintln!("Unable to access status endpoint: {}", *e);
                    continue;
                }
                mapped.push(sock);
                break;
            }
        }

        if attempt >= max_tries {
            return Err(UnitctlError::WaitTimeoutError);
        }
    }

    return Ok(mapped);
}

fn find_socket_address_from_instance(socket_use: SocketUse) -> Result<ControlSocket, UnitctlError> {
    let instances = UnitdInstance::running_unitd_instances();
    if instances.is_empty() {
        return Err(UnitctlError::NoUnitInstancesError);
    } else if instances.len() > 1 {
        let suggestion: String =
            "Multiple unit instances found. Specify the socket address(es) to the instance you wish \
            to control using the `--control-socket-address` flag"
                .to_string();
        return Err(UnitctlError::MultipleUnitInstancesError { suggestion });
    }

    let instance = instances.first().unwrap();
    choose_socket(
        instance.control_api_socket_address(),
        instance.status_socket_address(),
        socket_use,
    )
}

/// Picks the socket of one unitd for `socket_use` from its control socket
/// and its status socket, either of which can be missing.
fn choose_socket(
    control: Option<String>,
    status: Option<String>,
    socket_use: SocketUse,
) -> Result<ControlSocket, UnitctlError> {
    let parse = |address: String| {
        ControlSocket::try_from(address).map_err(|error| UnitctlError::ControlSocketError {
            kind: ControlSocketErrorKind::Parse,
            message: error.to_string(),
        })
    };

    match (socket_use, control, status) {
        (SocketUse::Status, _, Some(status)) => parse(status),
        (_, Some(control), _) => parse(control),
        (SocketUse::Control, None, Some(status)) => {
            Err(UnitctlError::ControlApiDisabledError { status_socket: status })
        }
        (_, None, None) => Err(UnitctlError::NoSocketPathError),
    }
}

#[test]
fn status_prefers_the_status_socket() {
    let socket = choose_socket(
        Some("unix:/run/unit/control.sock".to_string()),
        Some("127.0.0.1:9090".to_string()),
        SocketUse::Status,
    )
    .expect("a socket");
    assert_eq!(socket.to_string(), "http://127.0.0.1:9090/");
}

#[test]
fn status_falls_back_to_the_control_socket() {
    // FreeUnit 1.37 has no status socket.
    let socket =
        choose_socket(Some("unix:/run/unit/control.sock".to_string()), None, SocketUse::Status).expect("a socket");
    assert_eq!(socket.to_string(), "unix:/run/unit/control.sock");
}

#[test]
fn the_control_api_never_goes_to_the_status_socket() {
    let socket = choose_socket(
        Some("unix:/run/unit/control.sock".to_string()),
        Some("127.0.0.1:9090".to_string()),
        SocketUse::Control,
    )
    .expect("a socket");
    assert_eq!(socket.to_string(), "unix:/run/unit/control.sock");

    match choose_socket(None, Some("127.0.0.1:9090".to_string()), SocketUse::Control) {
        Err(UnitctlError::ControlApiDisabledError { status_socket }) => assert_eq!(status_socket, "127.0.0.1:9090"),
        other => panic!("expected ControlApiDisabledError, got {:?}", other),
    }
}

#[test]
fn no_socket_at_all_is_no_socket_path() {
    for socket_use in [SocketUse::Control, SocketUse::Status] {
        assert!(matches!(
            choose_socket(None, None, socket_use),
            Err(UnitctlError::NoSocketPathError)
        ));
    }
}

#[test]
fn wait_for_unavailable_unix_socket() {
    let control_socket = ControlSocket::try_from("unix:/tmp/this_socket_does_not_exist.sock");
    let cli = UnitCtl {
        control_socket_addresses: Some(vec![control_socket.unwrap()]),
        wait_time_seconds: Some(1u8),
        wait_max_tries: Some(3u8),
        command: crate::unitctl::Commands::Status {
            output_format: crate::output_format::OutputFormat::JsonPretty,
        },
    };
    let error = wait_for_sockets(&cli).expect_err("Expected error, but no error received");
    match error {
        UnitctlError::WaitTimeoutError => {}
        _ => panic!("Expected WaitTimeoutError: {}", error),
    }
}

#[test]
fn wait_for_unavailable_tcp_socket() {
    let control_socket = ControlSocket::try_from("http://127.0.0.1:9783456");
    let cli = UnitCtl {
        control_socket_addresses: Some(vec![control_socket.unwrap()]),
        wait_time_seconds: Some(1u8),
        wait_max_tries: Some(3u8),
        command: crate::unitctl::Commands::Status {
            output_format: crate::output_format::OutputFormat::JsonPretty,
        },
    };

    let error = wait_for_sockets(&cli).expect_err("Expected error, but no error received");
    match error {
        UnitctlError::WaitTimeoutError => {}
        _ => panic!("Expected WaitTimeoutError"),
    }
}

/// Runs the wait loop with two tries of 1 s against a controller that
/// accepts every connection and never answers.  It must stop with
/// WaitTimeoutError, after two attempts of 1 s and one sleep of 1 s.
#[cfg(test)]
fn wait_for_silent_controller(control_socket: ControlSocket) {
    use std::sync::mpsc;
    use std::time::Instant;

    let cli = UnitCtl {
        control_socket_addresses: Some(vec![control_socket]),
        wait_time_seconds: Some(1u8),
        wait_max_tries: Some(2u8),
        command: crate::unitctl::Commands::Status {
            output_format: crate::output_format::OutputFormat::JsonPretty,
        },
    };

    // The outer bound only stops the test from hanging when the loop has
    // no bound of its own.
    let (sender, receiver) = mpsc::channel();
    let started = Instant::now();
    std::thread::spawn(move || {
        let outcome = match wait_for_sockets(&cli) {
            Err(UnitctlError::WaitTimeoutError) => Ok(()),
            Err(error) => Err(format!("expected WaitTimeoutError, got {}", error)),
            Ok(_) => Err("expected WaitTimeoutError, got a socket".to_string()),
        };
        let _ = sender.send(outcome);
    });

    match receiver.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(())) => {}
        Ok(Err(message)) => panic!("{}", message),
        Err(_) => panic!("wait_for_sockets() did not return within 10s"),
    }
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(6), "wait took {:?}", elapsed);
}

/// A controller on a Unix socket that accepts the connection and never
/// answers must not hold the wait loop past its bound.
#[test]
fn wait_for_silent_unix_socket() {
    use std::os::unix::net::UnixListener;

    let dir = tempfile::tempdir().expect("temporary directory");
    let path = dir.path().join("silent.sock");
    let listener = UnixListener::bind(&path).expect("bind socket file");

    // Accept every connection and keep it open without an answer.
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming() {
            match stream {
                Ok(stream) => held.push(stream),
                Err(_) => break,
            }
        }
    });

    wait_for_silent_controller(ControlSocket::try_from(format!("unix:{}", path.display())).expect("parse unix:path"));
}

/// The same for a controller on a TCP socket.
#[test]
fn wait_for_silent_tcp_socket() {
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a TCP port");
    let address = listener.local_addr().expect("local address");

    std::thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming() {
            match stream {
                Ok(stream) => held.push(stream),
                Err(_) => break,
            }
        }
    });

    wait_for_silent_controller(ControlSocket::try_from(format!("http://{}", address)).expect("parse http address"));
}
