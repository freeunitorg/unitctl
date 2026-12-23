//! `unitctl web`: a page that draws the status of one unitd, served by this
//! binary.
//!
//! A page for a person or two needs no event loop: the server is std::net
//! with one thread per connection, at most MAX_CONNECTIONS at a time.
//!
//! It is read-only by construction.  It answers GET and HEAD for its own
//! three files, and it asks unitd for two documents only, GET /status and
//! GET /metrics.  Nothing a browser sends reaches any other path of the
//! control API, and no part of a request is passed on.
//!
//! One thread asks unitd for /status once per interval while at least one
//! page listens on /events, however many do, and hands each answer to all of
//! them as a server-sent event.  So a page left open in three tabs costs
//! unitd one request per interval, and no page costs nothing.
//!
//! The Host header is checked, against DNS rebinding: a page of another site
//! whose name an attacker points at 127.0.0.1 sends its own name, and gets
//! 403.  An IP literal, "localhost" and the names given with --allow-host
//! pass.  A request another site's page makes (Sec-Fetch-Site: cross-site)
//! gets only the page itself, never the data.

use crate::unitctl::{UnitCtl, WebArgs};
use crate::unitctl_error::UnitctlError;
use crate::wait;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};
use unit_client_rs::control_socket_address::ControlSocket;
use unit_client_rs::unit_client::UnitClient;

const INDEX_HTML: &str = include_str!("../../web/index.html");
const APP_JS: &str = include_str!("../../web/app.js");
const APP_CSS: &str = include_str!("../../web/app.css");

/// Connections served at once.  An open page holds one for /events.
const MAX_CONNECTIONS: usize = 32;
/// The longest request head taken: request line and headers.
const MAX_HEAD: usize = 8 * 1024;
/// How long a client has to send its whole request head.
const HEAD_TIMEOUT: Duration = Duration::from_secs(5);
/// How long one write to a client may block.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// A comment line on /events this often, so a page that went away is
/// noticed even when unitd is slower than this to answer.
const KEEPALIVE: Duration = Duration::from_secs(15);
/// How long unitd has to answer one request.
const UNITD_TIMEOUT: Duration = Duration::from_secs(5);

/// Sent with every answer.  The page loads only its own script and style
/// and talks only to this server; nothing caches the status.
const COMMON_HEADERS: &str = "Connection: close\r\n\
    Cache-Control: no-store\r\n\
    X-Content-Type-Options: nosniff\r\n\
    Referrer-Policy: no-referrer\r\n\
    X-Frame-Options: DENY\r\n\
    Cross-Origin-Resource-Policy: same-origin\r\n\
    Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; \
    connect-src 'self'; img-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n";

pub fn cmd(cli: &UnitCtl, args: &WebArgs) -> Result<(), UnitctlError> {
    let mut sockets = wait::wait_for_status_sockets(cli)?;
    if sockets.len() != 1 {
        return Err(UnitctlError::WebError {
            message: "unitctl web shows one unitd: give -s once".to_string(),
        });
    }
    let socket = sockets.remove(0);

    let listener = TcpListener::bind(args.listen).map_err(|error| UnitctlError::WebError {
        message: format!("cannot listen on {}: {}", args.listen, error),
    })?;
    let address = listener
        .local_addr()
        .map_err(|source| UnitctlError::IoError { source })?;
    if !address.ip().is_loopback() {
        eprintln!(
            "Warning: {} is reachable from other machines, and whoever reaches it sees the status of unitd",
            address
        );
    }

    let web = Arc::new(Web::new(
        socket,
        Duration::from_secs(args.interval_seconds.into()),
        &args.allow_hosts,
    ));
    println!("Serving http://{}/ for unitd at {}", address, web.socket);
    serve(listener, web);
    Ok(())
}

struct Web {
    socket: ControlSocket,
    interval: Duration,
    /// Lower case, without a trailing dot.
    allowed_hosts: Vec<String>,
    /// The body of GET /about.
    about: String,
    feed: Feed,
    connections: AtomicUsize,
}

impl Web {
    fn new(socket: ControlSocket, interval: Duration, allow_hosts: &[String]) -> Self {
        let about = serde_json::json!({
            "unitctl": env!("CARGO_PKG_VERSION"),
            "socket": socket.to_string(),
            "interval": interval.as_secs(),
        })
        .to_string();

        Web {
            socket,
            interval,
            allowed_hosts: allow_hosts.iter().map(|name| normalize_host_name(name)).collect(),
            about,
            feed: Feed::default(),
            connections: AtomicUsize::new(0),
        }
    }
}

/// The last /status, as a server-sent event, and who waits for the next.
#[derive(Default)]
struct Feed {
    state: Mutex<FeedState>,
    /// Signalled when a listener comes and when a new event is in.
    changed: Condvar,
}

#[derive(Default)]
struct FeedState {
    listeners: usize,
    /// Counts the events; 0 before the first.
    sequence: u64,
    event: Arc<str>,
    taken: Option<Instant>,
}

impl Feed {
    fn lock(&self) -> MutexGuard<'_, FeedState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Counts a page on /events for as long as it listens.
struct Listening<'a>(&'a Feed);

impl<'a> Listening<'a> {
    fn start(feed: &'a Feed) -> Self {
        feed.lock().listeners += 1;
        feed.changed.notify_all();
        Listening(feed)
    }
}

impl Drop for Listening<'_> {
    fn drop(&mut self) {
        self.0.lock().listeners -= 1;
    }
}

/// Holds one of the MAX_CONNECTIONS places.
struct Place<'a>(&'a AtomicUsize);

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn serve(listener: TcpListener, web: Arc<Web>) {
    {
        let web = Arc::clone(&web);
        thread::spawn(move || poll(&web));
    }

    for stream in listener.incoming() {
        let mut stream = match stream {
            Ok(stream) => stream,
            Err(error) => {
                // Out of file descriptors, most likely: wait for some to
                // close rather than spin.
                eprintln!("unitctl web: accept failed: {}", error);
                thread::sleep(Duration::from_millis(100));
                continue;
            }
        };

        if web.connections.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            web.connections.fetch_sub(1, Ordering::SeqCst);
            // A short answer fits in the socket buffer, so this does not
            // block the loop.
            let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
            let _ = respond(
                &mut stream,
                503,
                "text/plain; charset=utf-8",
                b"Too many connections\n",
                false,
            );
            continue;
        }

        let web_for_thread = Arc::clone(&web);
        let spawned = thread::Builder::new().name("unitctl-web".to_string()).spawn(move || {
            let _place = Place(&web_for_thread.connections);
            let _ = answer(&mut stream, &web_for_thread);
            close(stream);
        });
        if spawned.is_err() {
            // The closure, and with it the place it would have freed, is gone.
            web.connections.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// Asks unitd for /status once per interval while a page listens.
fn poll(web: &Web) {
    loop {
        {
            let mut state = web.feed.lock();
            while state.listeners == 0 {
                state = web.feed.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
            }
        }

        let event = status_event(&web.socket);
        {
            let mut state = web.feed.lock();
            state.sequence += 1;
            state.event = event.into();
            state.taken = Some(Instant::now());
        }
        web.feed.changed.notify_all();
        thread::sleep(web.interval);
    }
}

/// One GET to unitd, with a bound on how long it may take.
fn get(socket: &ControlSocket, path: &str) -> Result<Vec<u8>, String> {
    UnitClient::new(socket.clone())
        .with_timeout(UNITD_TIMEOUT)
        .send_request_and_collect_body("GET", path, None, b"")
        .map_err(|error| error.to_string())
}

/// /status as one server-sent event.  An event's data ends at a line break,
/// so the document is written again on one line, which also proves it is
/// JSON.
fn status_event(socket: &ControlSocket) -> String {
    let status = get(socket, "/status").and_then(|body| {
        serde_json::from_slice::<serde_json::Value>(&body)
            .map(|document| document.to_string())
            .map_err(|error| format!("its answer to GET /status is not JSON: {}", error))
    });
    match status {
        Ok(document) => format!("event: status\ndata: {}\n\n", document),
        Err(error) => format!("event: failure\ndata: {}\n\n", serde_json::json!({ "error": error })),
    }
}

struct Request {
    method: String,
    path: String,
    host: Option<String>,
    cross_site: bool,
}

/// Reads the request head within HEAD_TIMEOUT.  None when it is cut short,
/// too long or not HTTP.
fn read_request(stream: &mut TcpStream) -> io::Result<Option<Request>> {
    let deadline = Instant::now() + HEAD_TIMEOUT;
    let mut head = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];

    let length = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(None);
        }
        stream.set_read_timeout(Some(left))?;
        let read = match stream.read(&mut chunk) {
            Ok(0) => return Ok(None),
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                return Ok(None)
            }
            Err(error) => return Err(error),
        };
        head.extend_from_slice(&chunk[..read]);

        let mut headers = [httparse::EMPTY_HEADER; 32];
        let mut request = httparse::Request::new(&mut headers);
        match request.parse(&head) {
            Ok(httparse::Status::Complete(length)) => break length,
            Ok(httparse::Status::Partial) if head.len() < MAX_HEAD => continue,
            _ => return Ok(None),
        }
    };
    if length > MAX_HEAD {
        return Ok(None);
    }

    let mut headers = [httparse::EMPTY_HEADER; 32];
    let mut request = httparse::Request::new(&mut headers);
    if request.parse(&head[..length]).is_err() {
        return Ok(None);
    }
    let header = |name: &str| {
        request
            .headers
            .iter()
            .find(|header| header.name.eq_ignore_ascii_case(name))
            .and_then(|header| std::str::from_utf8(header.value).ok())
            .map(|value| value.trim().to_string())
    };

    Ok(Some(Request {
        method: request.method.unwrap_or_default().to_string(),
        path: request.path.unwrap_or_default().to_string(),
        host: header("host"),
        cross_site: header("sec-fetch-site").is_some_and(|site| site.eq_ignore_ascii_case("cross-site")),
    }))
}

/// Closes a connection without throwing away the answer.  Unread bytes of
/// the request, such as the body of a PUT, would turn the close into a
/// reset, and a reset can discard the answer before the client reads it.
/// So the write side is shut first, and what the client still sends is
/// read and dropped, for a moment and up to a limit.
fn close(mut stream: TcpStream) {
    let _ = stream.shutdown(Shutdown::Write);
    let deadline = Instant::now() + Duration::from_millis(500);
    let mut sink = [0u8; 4096];
    let mut drained = 0;
    while drained < 64 * 1024 {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || stream.set_read_timeout(Some(left)).is_err() {
            break;
        }
        match stream.read(&mut sink) {
            Ok(0) | Err(_) => break,
            Ok(read) => drained += read,
        }
    }
}

fn answer(stream: &mut TcpStream, web: &Web) -> io::Result<()> {
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    let text = "text/plain; charset=utf-8";

    let Some(request) = read_request(stream)? else {
        return respond(stream, 400, text, b"Bad request\n", false);
    };
    if !host_allowed(request.host.as_deref(), &web.allowed_hosts) {
        return respond(
            stream,
            403,
            text,
            b"unitctl web does not answer to this host name. Start it with --allow-host NAME to allow one.\n",
            false,
        );
    }
    let head_only = match request.method.as_str() {
        "GET" => false,
        "HEAD" => true,
        _ => {
            return respond_with(
                stream,
                405,
                text,
                b"unitctl web only reads\n",
                false,
                "Allow: GET, HEAD\r\n",
            )
        }
    };

    let path = request.path.split('?').next().unwrap_or_default();
    if request.cross_site && !matches!(path, "/" | "/index.html") {
        return respond(stream, 403, text, b"Not for other sites\n", head_only);
    }

    let json = "application/json";
    match path {
        "/" | "/index.html" => respond(
            stream,
            200,
            "text/html; charset=utf-8",
            INDEX_HTML.as_bytes(),
            head_only,
        ),
        "/app.js" => respond(
            stream,
            200,
            "text/javascript; charset=utf-8",
            APP_JS.as_bytes(),
            head_only,
        ),
        "/app.css" => respond(stream, 200, "text/css; charset=utf-8", APP_CSS.as_bytes(), head_only),
        "/about" => respond(stream, 200, json, web.about.as_bytes(), head_only),
        "/status" | "/metrics" => {
            let content_type = if path == "/status" {
                json
            } else {
                "text/plain; version=0.0.4; charset=utf-8"
            };
            match get(&web.socket, path) {
                Ok(body) => respond(stream, 200, content_type, &body, head_only),
                Err(error) => {
                    let body = serde_json::json!({ "error": error }).to_string();
                    respond(stream, 502, json, body.as_bytes(), head_only)
                }
            }
        }
        "/events" if !head_only => events(stream, web),
        _ => respond(stream, 404, text, b"Not found\n", head_only),
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "",
    }
}

fn respond(stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8], head_only: bool) -> io::Result<()> {
    respond_with(stream, status, content_type, body, head_only, "")
}

fn respond_with(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
    head_only: bool,
    extra_headers: &str,
) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n{}{}\r\n",
        status,
        reason(status),
        content_type,
        body.len(),
        COMMON_HEADERS,
        extra_headers
    );
    stream.write_all(head.as_bytes())?;
    if !head_only {
        stream.write_all(body)?;
    }
    Ok(())
}

/// Streams /status to one page until it goes away.
fn events(stream: &mut TcpStream, web: &Web) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n{}\r\nretry: 3000\n\n",
        COMMON_HEADERS
    );
    stream.write_all(head.as_bytes())?;

    let _listening = Listening::start(&web.feed);
    // An event taken before this page came is sent at once if it is recent;
    // one from before a pause, when no page listened, is not.
    let mut seen = {
        let state = web.feed.lock();
        let recent = state
            .taken
            .is_some_and(|taken| taken.elapsed() <= web.interval + UNITD_TIMEOUT);
        if recent {
            0
        } else {
            state.sequence
        }
    };

    loop {
        let event = {
            let state = web.feed.lock();
            let (state, wait) = web
                .feed
                .changed
                .wait_timeout_while(state, KEEPALIVE, |state| state.sequence == seen)
                .unwrap_or_else(PoisonError::into_inner);
            if wait.timed_out() {
                None
            } else {
                seen = state.sequence;
                Some(Arc::clone(&state.event))
            }
        };
        match event {
            Some(event) => stream.write_all(event.as_bytes())?,
            None => stream.write_all(b": keepalive\n\n")?,
        }
    }
}

/// Lower case and without the trailing dot of a fully qualified name.
fn normalize_host_name(name: &str) -> String {
    name.trim().trim_end_matches('.').to_ascii_lowercase()
}

/// Whether a request with this Host header is answered: an IP literal,
/// "localhost" or a name given with --allow-host, with or without a port.
/// DNS rebinding needs a name the attacker controls, so an IP literal is
/// safe to take.
fn host_allowed(host: Option<&str>, allowed: &[String]) -> bool {
    let Some(host) = host else {
        return false;
    };
    let port_ok =
        |port: &str| port.is_empty() || port.strip_prefix(':').is_some_and(|port| port.parse::<u16>().is_ok());

    if let Some(rest) = host.strip_prefix('[') {
        return match rest.split_once(']') {
            Some((address, port)) => port_ok(port) && address.parse::<Ipv6Addr>().is_ok(),
            None => false,
        };
    }

    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.parse::<u16>().is_ok() => name,
        Some(_) => return false,
        None => host,
    };
    if name.parse::<Ipv4Addr>().is_ok() {
        return true;
    }
    let name = normalize_host_name(name);
    !name.is_empty() && (name == "localhost" || allowed.contains(&name))
}

/// The --listen value: an IP address and a port.
pub(crate) fn parse_listen_address(value: &str) -> Result<SocketAddr, String> {
    value
        .parse::<SocketAddr>()
        .map_err(|_| format!("{} is not an IP address and port, such as 127.0.0.1:7080", value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;

    #[test]
    fn host_names_that_pass() {
        let allowed = vec!["dash.example".to_string()];
        for host in [
            "127.0.0.1",
            "127.0.0.1:7080",
            "10.0.0.5:80",
            "[::1]",
            "[::1]:7080",
            "localhost",
            "LocalHost:7080",
            "localhost.:7080",
            "dash.example",
            "DASH.example.:443",
        ] {
            assert!(host_allowed(Some(host), &allowed), "{}", host);
        }
    }

    #[test]
    fn host_names_that_do_not() {
        let allowed = vec!["dash.example".to_string()];
        for host in [
            "",
            ":7080",
            "evil.example",
            "localhost.evil.example",
            "dash.example.evil",
            "127.0.0.1.nip.io",
            "127.1",
            "localhost:port",
            "localhost:99999",
            "[::1",
            "[::1]x",
            "[localhost]",
            "::1",
        ] {
            assert!(!host_allowed(Some(host), &allowed), "{}", host);
        }
        assert!(!host_allowed(None, &allowed));
    }

    #[test]
    fn listen_addresses() {
        assert_eq!(
            parse_listen_address("127.0.0.1:7080").unwrap(),
            "127.0.0.1:7080".parse().unwrap()
        );
        assert!(parse_listen_address("[::1]:0").is_ok());
        assert!(parse_listen_address("localhost:7080").is_err());
        assert!(parse_listen_address("7080").is_err());
    }

    /// A unitd that answers GET /status and GET /metrics and records every
    /// request line it gets.
    fn fake_unitd() -> (ControlSocket, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = io::BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap() == 0 || header == "\r\n" {
                        break;
                    }
                }
                log.lock().unwrap().push(line.trim().to_string());
                let (status, body) = match line.split(' ').nth(1) {
                    Some("/status") => (
                        "200 OK",
                        "{\n  \"connections\": {\"accepted\": 1, \"active\": 1, \"idle\": 0, \"closed\": 0},\n  \"requests\": {\"total\": 1},\n  \"applications\": {}\n}",
                    ),
                    Some("/metrics") => ("200 OK", "unit_requests_total 1\n"),
                    _ => ("404 Not Found", "{\"error\": \"Value doesn't exist.\"}"),
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    status,
                    body.len(),
                    body
                );
            }
        });
        (
            ControlSocket::try_from(format!("http://{}", address).as_str()).unwrap(),
            seen,
        )
    }

    fn start_web(socket: ControlSocket) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let web = Arc::new(Web::new(socket, Duration::from_secs(1), &[]));
        thread::spawn(move || serve(listener, web));
        address
    }

    fn send(address: SocketAddr, request: &str) -> String {
        let mut stream = TcpStream::connect(address).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        answer
    }

    #[test]
    fn it_serves_its_page_and_passes_on_status_only() {
        let (socket, seen) = fake_unitd();
        let address = start_web(socket);
        let get = |path: &str, extra: &str| {
            send(
                address,
                &format!("GET {} HTTP/1.1\r\nHost: 127.0.0.1\r\n{}\r\n", path, extra),
            )
        };

        let page = get("/", "");
        assert!(page.starts_with("HTTP/1.1 200 OK\r\n"), "{}", page);
        assert!(page.contains("Content-Security-Policy: default-src 'none'; script-src 'self';"));
        assert!(page.contains("<script src=\"app.js\""));
        assert!(get("/app.js", "").contains("EventSource('events')"));

        let status = get("/status?x=1", "");
        assert!(status.starts_with("HTTP/1.1 200 OK\r\n"), "{}", status);
        assert!(status.contains("Content-Type: application/json\r\n"));
        assert!(status.ends_with("\"applications\": {}\n}"), "{}", status);
        assert!(get("/metrics", "").ends_with("unit_requests_total 1\n"));

        // Nothing else reaches unitd, whatever the path looks like.
        for path in [
            "/config",
            "/config/listeners",
            "/control/applications/a/restart",
            "/status/../config",
        ] {
            assert!(get(path, "").starts_with("HTTP/1.1 404 "), "{}", path);
        }
        assert_eq!(*seen.lock().unwrap(), ["GET /status HTTP/1.1", "GET /metrics HTTP/1.1"]);
    }

    #[test]
    fn it_refuses_what_it_does_not_serve() {
        let (socket, seen) = fake_unitd();
        let address = start_web(socket);

        let put = send(
            address,
            "PUT /status HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 2\r\n\r\n{}",
        );
        assert!(put.starts_with("HTTP/1.1 405 "), "{}", put);
        assert!(put.contains("Allow: GET, HEAD\r\n"));

        let rebound = send(address, "GET /status HTTP/1.1\r\nHost: evil.example:7080\r\n\r\n");
        assert!(rebound.starts_with("HTTP/1.1 403 "), "{}", rebound);
        let no_host = send(address, "GET /status HTTP/1.0\r\n\r\n");
        assert!(no_host.starts_with("HTTP/1.1 403 "), "{}", no_host);

        let cross_site = "HTTP/1.1\r\nHost: 127.0.0.1\r\nSec-Fetch-Site: cross-site\r\n\r\n";
        assert!(send(address, &format!("GET /status {}", cross_site)).starts_with("HTTP/1.1 403 "));
        assert!(send(address, &format!("GET /events {}", cross_site)).starts_with("HTTP/1.1 403 "));
        assert!(send(address, &format!("GET / {}", cross_site)).starts_with("HTTP/1.1 200 "));

        assert!(send(address, "garbage\r\n\r\n").starts_with("HTTP/1.1 400 "));
        let long = format!("GET /{} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n", "a".repeat(MAX_HEAD));
        assert!(send(address, &long).starts_with("HTTP/1.1 400 "));

        let head = send(address, "HEAD / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        assert!(
            head.starts_with("HTTP/1.1 200 OK\r\n") && head.ends_with("\r\n\r\n"),
            "{}",
            head
        );

        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn a_status_that_is_not_there_is_a_bad_gateway() {
        // A port that was free a moment ago: nothing listens there.
        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let socket = ControlSocket::try_from(format!("http://{}", free).as_str()).unwrap();
        let address = start_web(socket);

        let status = send(address, "GET /status HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(status.starts_with("HTTP/1.1 502 "), "{}", status);
        assert!(status.contains("{\"error\":"), "{}", status);
    }

    /// Reads /events until `count` events came, each with its data line.
    fn read_events(address: SocketAddr, count: usize) -> Vec<String> {
        let mut stream = TcpStream::connect(address).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        stream
            .write_all(b"GET /events HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .unwrap();
        let mut reader = io::BufReader::new(stream);
        let mut lines = Vec::new();
        while lines.iter().filter(|line: &&String| line.starts_with("data: ")).count() < count {
            let mut line = String::new();
            assert!(reader.read_line(&mut line).unwrap() > 0, "closed after {:?}", lines);
            lines.push(line.trim_end().to_string());
        }
        lines
    }

    #[test]
    fn pages_share_one_request_per_interval() {
        let (socket, seen) = fake_unitd();
        let address = start_web(socket);

        let one = thread::spawn(move || read_events(address, 3));
        let two = thread::spawn(move || read_events(address, 2));
        let one = one.join().unwrap();
        let two = two.join().unwrap();

        assert!(one.contains(&"HTTP/1.1 200 OK".to_string()));
        assert!(one.contains(&"Content-Type: text/event-stream".to_string()));
        let data: Vec<&String> = one.iter().filter(|line| line.starts_with("data: ")).collect();
        assert_eq!(data.len(), 3);
        // The document is on one line, as the server wrote it otherwise.
        assert_eq!(
            data[0].as_str(),
            "data: {\"connections\":{\"accepted\":1,\"active\":1,\"idle\":0,\"closed\":0},\"requests\":{\"total\":1},\"applications\":{}}"
        );
        assert!(two.iter().any(|line| line == "event: status"));

        // Three events for one page and two for the other, at one a second,
        // took three requests or so, not five.
        let requests = seen.lock().unwrap().len();
        assert!((3..=4).contains(&requests), "{} requests", requests);
    }

    #[test]
    fn a_failing_unitd_is_an_event_too() {
        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let socket = ControlSocket::try_from(format!("http://{}", free).as_str()).unwrap();
        let address = start_web(socket);

        let lines = read_events(address, 1);
        assert!(lines.contains(&"event: failure".to_string()), "{:?}", lines);
        assert!(
            lines.iter().any(|line| line.starts_with("data: {\"error\":")),
            "{:?}",
            lines
        );
    }
}
