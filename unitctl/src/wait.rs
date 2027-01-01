use crate::pick;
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

/// Why one try to reach a server failed, and whether another try can help.
enum TryError {
    /// unitd may not be up yet: no instance, no socket file, no answer.
    Again(UnitctlError),
    /// Trying again cannot help: a bad address, no permission, no choice.
    Stop(UnitctlError),
}

impl TryError {
    fn into_inner(self) -> UnitctlError {
        match self {
            TryError::Again(error) | TryError::Stop(error) => error,
        }
    }
}

/// Finds the socket of each server and, with --wait-timeout-seconds, waits
/// until it answers GET /status.  The addresses given with -s are used as
/// they are; without them the running unitd is discovered, and
/// `socket_use` picks its socket.  When several unitd run and a person is at
/// the terminal, unitctl asks which one to use.
///
/// Without --wait-timeout-seconds there is one try and no request: a socket
/// that does not exist is an error at once.  With it, discovery and the
/// request are tried up to --wait-max-tries times, the given number of
/// seconds apart.
pub fn wait_for_sockets_for(cli: &UnitCtl, socket_use: SocketUse) -> Result<Vec<ControlSocket>, UnitctlError> {
    let wait = cli.wait_time_seconds.map(|seconds| Duration::from_secs(seconds as u64));
    let tries = cli.wait_max_tries.unwrap_or(1);

    match &cli.control_socket_addresses {
        Some(addresses) => addresses
            .iter()
            .map(|address| retry(wait, tries, || reach(address.clone(), wait)))
            .collect(),
        None => {
            // Discover until a socket is found, then only try that one, so
            // the person is asked at most once.
            let mut found: Option<ControlSocket> = None;
            let socket = retry(wait, tries, || {
                let socket = match &found {
                    Some(socket) => socket.clone(),
                    None => {
                        let socket = discover(socket_use)?;
                        found = Some(socket.clone());
                        socket
                    }
                };
                reach(socket, wait)
            })?;
            Ok(vec![socket])
        }
    }
}

/// Runs `try_once` once without `wait`, or up to `tries` times, `wait`
/// apart, until it succeeds or fails for good.
fn retry<T>(
    wait: Option<Duration>,
    tries: u8,
    mut try_once: impl FnMut() -> Result<T, TryError>,
) -> Result<T, UnitctlError> {
    let Some(wait) = wait else {
        return try_once().map_err(TryError::into_inner);
    };

    let tries = tries.max(1);
    for attempt in 1..=tries {
        if attempt > 1 {
            eprintln!("Waiting {}s for unitd, try {}/{}...", wait.as_secs(), attempt, tries);
            std::thread::sleep(wait);
        }
        match try_once() {
            Ok(value) => return Ok(value),
            Err(TryError::Stop(error)) => return Err(error),
            Err(TryError::Again(error)) => eprintln!("{}", error),
        }
    }
    Err(UnitctlError::WaitTimeoutError)
}

/// Checks that the socket exists and, when waiting, that it answers.
fn reach(address: ControlSocket, wait: Option<Duration>) -> Result<ControlSocket, TryError> {
    let socket = address.validate().map_err(|error| match error {
        UnitClientError::UnixSocketNotFound { .. } => TryError::Again(UnitctlError::ControlSocketError {
            kind: ControlSocketErrorKind::NotFound,
            message: error.to_string(),
        }),
        // No permission or a bad address: the message names it, and a
        // permission error says how to run unitctl instead.
        _ => TryError::Stop(UnitctlError::UnitClientError { source: error }),
    })?;

    if let Some(wait) = wait {
        // A stopped controller accepts the connection into the backlog and
        // never answers.  Bound each try by the interval between tries, so
        // the loop goes on.
        let attempt_time = wait.max(Duration::from_secs(1));
        UnitClient::new(socket.clone())
            .with_timeout(attempt_time)
            .status()
            .map_err(|error| {
                // Waiting does not give the right to open the socket.
                let stop = matches!(*error, UnitClientError::SocketPermissionsError { .. });
                let error = UnitctlError::UnitClientError { source: *error };
                if stop {
                    TryError::Stop(error)
                } else {
                    TryError::Again(error)
                }
            })?;
    }
    Ok(socket)
}

/// Finds the one running unitd, or asks which one when several run.
fn discover(socket_use: SocketUse) -> Result<ControlSocket, TryError> {
    let instances = UnitdInstance::running_unitd_instances();
    let instance = match instances.len() {
        0 => return Err(TryError::Again(UnitctlError::NoUnitInstancesError)),
        1 => &instances[0],
        _ => {
            let summaries: Vec<String> = instances.iter().map(UnitdInstance::summary).collect();
            match pick::choose_on_terminal("Several unitd instances are running:", &summaries) {
                Some(index) => &instances[index],
                None => {
                    let suggestion = format!(
                        "Multiple unit instances found:\n  {}\nSpecify the socket address(es) to the instance you \
                         wish to control using the `--control-socket-address` flag",
                        summaries.join("\n  ")
                    );
                    return Err(TryError::Stop(UnitctlError::MultipleUnitInstancesError { suggestion }));
                }
            }
        }
    };

    choose_socket(
        instance.control_api_socket_address(),
        instance.status_socket_address(),
        socket_use,
    )
    .map_err(TryError::Stop)
}

/// Picks the socket of one unitd for `socket_use` from its control socket
/// and its status socket, either of which can be missing.
pub(crate) fn choose_socket(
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
    // A port that was free a moment ago: the connection is refused.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("a free port")
        .port();
    let control_socket = ControlSocket::try_from(format!("http://127.0.0.1:{}", port));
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

#[test]
fn a_success_on_the_last_try_is_a_success() {
    let mut tries = 0;
    let result = retry(Some(Duration::ZERO), 3, || {
        tries += 1;
        if tries < 3 {
            Err(TryError::Again(UnitctlError::NoUnitInstancesError))
        } else {
            Ok(tries)
        }
    });
    assert_eq!(result.ok(), Some(3));
}

#[test]
fn retry_stops_after_the_last_try_and_on_a_lasting_error() {
    let mut tries = 0;
    let result: Result<(), _> = retry(Some(Duration::ZERO), 3, || {
        tries += 1;
        Err(TryError::Again(UnitctlError::NoUnitInstancesError))
    });
    assert!(matches!(result, Err(UnitctlError::WaitTimeoutError)));
    assert_eq!(tries, 3);

    let mut tries = 0;
    let result: Result<(), _> = retry(Some(Duration::ZERO), 3, || {
        tries += 1;
        Err(TryError::Stop(UnitctlError::NoSocketPathError))
    });
    assert!(matches!(result, Err(UnitctlError::NoSocketPathError)));
    assert_eq!(tries, 1);
}

#[test]
fn without_wait_there_is_one_try_and_its_own_error() {
    let mut tries = 0;
    let result: Result<(), _> = retry(None, 3, || {
        tries += 1;
        Err(TryError::Again(UnitctlError::NoUnitInstancesError))
    });
    assert!(matches!(result, Err(UnitctlError::NoUnitInstancesError)));
    assert_eq!(tries, 1);
}
