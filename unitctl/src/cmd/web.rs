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
use std::borrow::Cow;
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
/// Pages on /events at once.  Fewer than MAX_CONNECTIONS, so that idle
/// listeners cannot keep the page itself from loading.
const MAX_LISTENERS: usize = 24;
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
const COMMON_HEADERS: &str = "Cache-Control: no-store\r\n\
    X-Content-Type-Options: nosniff\r\n\
    Referrer-Policy: no-referrer\r\n\
    X-Frame-Options: DENY\r\n\
    Cross-Origin-Resource-Policy: same-origin\r\n\
    Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; \
    connect-src 'self'; img-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n";

pub fn cmd(cli: &UnitCtl, args: &WebArgs) -> Result<(), UnitctlError> {
    let mut sockets = wait::wait_for_status_sockets(cli)?;
    if sockets.len() != 1 {
        return Err(UnitctlError::ServeError {
            message: "unitctl web shows one unitd: give -s once".to_string(),
        });
    }
    let socket = sockets.remove(0);

    let interval = Duration::from_secs(args.interval_seconds.into());
    let public = args.public.then(|| args.show_apps.clone());

    // unitd started this process as an application of the type "external".
    if std::env::var_os("NXT_UNIT_INIT").is_some() {
        #[cfg(feature = "libunit")]
        return crate::libunit::run(Web::new(socket, interval, &args.allow_hosts, public, false));
        #[cfg(not(feature = "libunit"))]
        return Err(UnitctlError::ServeError {
            message: "this unitctl is built without libunit and cannot run as an application of unitd".to_string(),
        });
    }

    let listener = TcpListener::bind(args.listen).map_err(|error| UnitctlError::ServeError {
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

    let stream = public.is_none();
    let web = Arc::new(Web::new(socket, interval, &args.allow_hosts, public, stream));
    println!("Serving http://{}/ for unitd at {}", address, web.socket);
    serve(listener, web);
    Ok(())
}

/// The body of /status, or why there is none.
type Snapshot = Result<Arc<[u8]>, String>;

pub(crate) struct Web {
    socket: ControlSocket,
    interval: Duration,
    /// Lower case, without a trailing dot.
    allowed_hosts: Vec<String>,
    /// The body of GET /about.
    about: String,
    feed: Feed,
    connections: AtomicUsize,
    /// Some for a page anybody can open: the applications it may show.
    public: Option<Vec<String>>,
    /// Whether /events is served.  Else the page polls /status.
    stream: bool,
    /// The last /status a polling page got, and when it was taken.
    snapshot: Mutex<Option<(Instant, Snapshot)>>,
}

impl Web {
    fn new(
        socket: ControlSocket,
        interval: Duration,
        allow_hosts: &[String],
        public: Option<Vec<String>>,
        stream: bool,
    ) -> Self {
        let shown = match (&public, allow_hosts.first()) {
            (None, _) => socket.to_string(),
            (Some(_), Some(name)) => name.clone(),
            (Some(_), None) => "unitd".to_string(),
        };
        let about = serde_json::json!({
            "unitctl": env!("CARGO_PKG_VERSION"),
            "socket": shown,
            "interval": interval.as_secs(),
            "stream": stream,
        })
        .to_string();

        Web {
            socket,
            interval,
            allowed_hosts: allow_hosts.iter().map(|name| normalize_host_name(name)).collect(),
            about,
            feed: Feed::default(),
            connections: AtomicUsize::new(0),
            public,
            stream,
            snapshot: Mutex::new(None),
        }
    }

    /// /status for a polling page.  unitd is asked at most once per
    /// interval, however many pages poll: they wait for each other here.
    fn snapshot(&self) -> Snapshot {
        let mut last = self.snapshot.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((taken, answer)) = last.as_ref() {
            if taken.elapsed() < self.interval {
                return answer.clone();
            }
        }
        let answer = get(&self.socket, "/status").and_then(|body| match &self.public {
            None => Ok(body.into()),
            Some(shown) => public_status(&body, shown),
        });
        if let (Some(_), Err(error)) = (&self.public, &answer) {
            eprintln!("unitctl web: {}", error);
        }
        // The reason can name a path of this machine.
        let answer = match &self.public {
            Some(_) => answer.map_err(|_| "no answer".to_string()),
            None => answer,
        };
        *last = Some((Instant::now(), answer.clone()));
        answer
    }
}

/// What a public page may see of /status: the counters of the server and the
/// named applications.  Built from the wanted members, so a member that a
/// later FreeUnit adds stays hidden.
fn public_status(body: &[u8], shown: &[String]) -> Snapshot {
    let status: serde_json::Value = serde_json::from_slice(body).map_err(|error| error.to_string())?;
    let number = |pointer: &str| status.pointer(pointer).and_then(serde_json::Value::as_u64);
    let applications: serde_json::Map<String, serde_json::Value> = shown
        .iter()
        .filter_map(|name| {
            let application = status.get("applications")?.get(name)?;
            let count = |pointer: &str| application.pointer(pointer).and_then(serde_json::Value::as_u64);
            Some((
                name.clone(),
                serde_json::json!({
                    "processes": {
                        "running": count("/processes/running"),
                        "starting": count("/processes/starting"),
                        "idle": count("/processes/idle"),
                    },
                    "requests": { "active": count("/requests/active") },
                }),
            ))
        })
        .collect();
    let public = serde_json::json!({
        "connections": {
            "accepted": number("/connections/accepted"),
            "active": number("/connections/active"),
            "idle": number("/connections/idle"),
            "closed": number("/connections/closed"),
        },
        "requests": { "total": number("/requests/total") },
        "applications": applications,
    });
    Ok(public.to_string().into_bytes().into())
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
    /// None when MAX_LISTENERS pages listen already.
    fn start(feed: &'a Feed) -> Option<Self> {
        {
            let mut state = feed.lock();
            if state.listeners >= MAX_LISTENERS {
                return None;
            }
            // The first page after a pause gets no answer from before the
            // pause: the poller asks unitd at once.
            if state.listeners == 0 {
                state.taken = None;
            }
            state.listeners += 1;
        }
        feed.changed.notify_all();
        Some(Listening(feed))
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
                &Response::new(503, TEXT, &b"Too many connections\n"[..]),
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

/// Asks unitd for /status once per interval while a page listens.  A page
/// that comes after a pause gets a fresh answer at once, not one from before
/// the pause.
fn poll(web: &Web) {
    loop {
        {
            let mut state = web.feed.lock();
            loop {
                // Nobody listens: wait for a page.  The last answer is
                // recent: wait for the rest of the interval.  Else ask now.
                let left = state.taken.and_then(|taken| web.interval.checked_sub(taken.elapsed()));
                let wait = match (state.listeners, left) {
                    (0, _) => None,
                    (_, Some(left)) if !left.is_zero() => Some(left),
                    _ => break,
                };
                state = match wait {
                    None => web.feed.changed.wait(state).unwrap_or_else(PoisonError::into_inner),
                    Some(wait) => {
                        web.feed
                            .changed
                            .wait_timeout(state, wait)
                            .unwrap_or_else(PoisonError::into_inner)
                            .0
                    }
                };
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

pub(crate) struct Request {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) host: Option<String>,
    pub(crate) cross_site: bool,
}

/// Reads the request head within HEAD_TIMEOUT.  None when it is cut short,
/// too long or not HTTP.
fn read_request(stream: &mut TcpStream) -> io::Result<Option<Request>> {
    let deadline = Instant::now() + HEAD_TIMEOUT;
    let mut head = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];

    // Read until the blank line that ends the head, then parse it once.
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
        let from = head.len().saturating_sub(3);
        head.extend_from_slice(&chunk[..read]);
        if let Some(end) = head[from..].windows(4).position(|window| window == b"\r\n\r\n") {
            break from + end + 4;
        }
        if head.len() >= MAX_HEAD {
            return Ok(None);
        }
    };
    if length > MAX_HEAD {
        return Ok(None);
    }

    let mut headers = [httparse::EMPTY_HEADER; 32];
    let mut request = httparse::Request::new(&mut headers);
    if !matches!(request.parse(&head[..length]), Ok(httparse::Status::Complete(_))) {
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

/// An answer that is complete when it is sent: all but /events.
pub(crate) struct Response {
    pub(crate) status: u16,
    content_type: &'static str,
    pub(crate) body: Cow<'static, [u8]>,
    extra_headers: &'static str,
}

impl Response {
    fn new(status: u16, content_type: &'static str, body: impl Into<Cow<'static, [u8]>>) -> Self {
        Response {
            status,
            content_type,
            body: body.into(),
            extra_headers: "",
        }
    }

    /// All headers but those of the connection, each ending in CRLF.
    pub(crate) fn headers(&self) -> String {
        format!(
            "Content-Type: {}\r\nContent-Length: {}\r\n{}{}",
            self.content_type,
            self.body.len(),
            COMMON_HEADERS,
            self.extra_headers
        )
    }
}

const TEXT: &str = "text/plain; charset=utf-8";
const JSON: &str = "application/json";

fn answer(stream: &mut TcpStream, web: &Web) -> io::Result<()> {
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;

    let Some(request) = read_request(stream)? else {
        return respond(stream, &Response::new(400, TEXT, &b"Bad request\n"[..]), false);
    };
    match route(&request, web) {
        Some(response) => respond(stream, &response, request.method == "HEAD"),
        None => events(stream, web),
    }
}

/// The answer to one request, however it came.  None stands for the stream
/// of /events, which only the TCP server can hold.
pub(crate) fn route(request: &Request, web: &Web) -> Option<Response> {
    if !host_allowed(request.host.as_deref(), &web.allowed_hosts) {
        return Some(Response::new(
            403,
            TEXT,
            &b"unitctl web does not answer to this host name. Start it with --allow-host NAME to allow one.\n"[..],
        ));
    }
    if !matches!(request.method.as_str(), "GET" | "HEAD") {
        let mut response = Response::new(405, TEXT, &b"unitctl web only reads\n"[..]);
        response.extra_headers = "Allow: GET, HEAD\r\n";
        return Some(response);
    }

    let path = request.path.split('?').next().unwrap_or_default();
    if request.cross_site && !matches!(path, "/" | "/index.html") {
        return Some(Response::new(403, TEXT, &b"Not for other sites\n"[..]));
    }

    let from_unitd = |content_type, answer: Result<Vec<u8>, String>| match answer {
        Ok(body) => Response::new(200, content_type, body),
        Err(error) => Response::new(
            502,
            JSON,
            serde_json::json!({ "error": error }).to_string().into_bytes(),
        ),
    };
    Some(match path {
        "/" | "/index.html" => Response::new(200, "text/html; charset=utf-8", INDEX_HTML.as_bytes()),
        "/app.js" => Response::new(200, "text/javascript; charset=utf-8", APP_JS.as_bytes()),
        "/app.css" => Response::new(200, "text/css; charset=utf-8", APP_CSS.as_bytes()),
        "/about" => Response::new(200, JSON, web.about.clone().into_bytes()),
        "/status" => from_unitd(JSON, web.snapshot().map(|body| body.to_vec())),
        "/metrics" if web.public.is_none() => {
            from_unitd("text/plain; version=0.0.4; charset=utf-8", get(&web.socket, "/metrics"))
        }
        "/events" if web.stream && request.method == "GET" => return None,
        _ => Response::new(404, TEXT, &b"Not found\n"[..]),
    })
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

fn respond(stream: &mut TcpStream, response: &Response, head_only: bool) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {} {}\r\nConnection: close\r\n{}\r\n",
        response.status,
        reason(response.status),
        response.headers()
    );
    stream.write_all(head.as_bytes())?;
    if !head_only {
        stream.write_all(&response.body)?;
    }
    Ok(())
}

/// Streams /status to one page until it goes away.
fn events(stream: &mut TcpStream, web: &Web) -> io::Result<()> {
    let Some(_listening) = Listening::start(&web.feed) else {
        // The page tries again after a while; see app.js.
        return respond(stream, &Response::new(503, TEXT, &b"Too many pages\n"[..]), false);
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: text/event-stream\r\n{}\r\nretry: 3000\n\n",
        COMMON_HEADERS
    );
    stream.write_all(head.as_bytes())?;

    // An event taken before this page came is sent at once if it is recent;
    // an older one is not, and the poller, woken by this page, takes a new
    // one now.
    let mut seen = {
        let state = web.feed.lock();
        let recent = state.taken.is_some_and(|taken| taken.elapsed() <= web.interval);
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

/// An --allow-host value: a bare host name, as the Host header carries it
/// without its port.
pub(crate) fn parse_host_name(value: &str) -> Result<String, String> {
    let name = normalize_host_name(value);
    let label_ok = |label: &str| {
        !label.is_empty()
            && label.len() <= 63
            && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    };
    if !name.is_empty() && name.len() <= 253 && name.split('.').all(label_ok) {
        Ok(name)
    } else {
        Err(format!(
            "{} is not a host name such as dash.example: no scheme, port or path",
            value
        ))
    }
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
    use crate::fake_unitd;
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
    fn allow_host_values() {
        assert_eq!(parse_host_name("Dash.Example.").unwrap(), "dash.example");
        assert_eq!(parse_host_name("unit-1").unwrap(), "unit-1");
        for bad in [
            "",
            "dash.example:8443",
            "http://dash.example",
            "dash..example",
            "-x.example",
            "a b",
            "dash/",
        ] {
            assert!(parse_host_name(bad).is_err(), "{}", bad);
        }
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

    fn start_web(socket: ControlSocket) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let web = Arc::new(Web::new(socket, Duration::from_secs(1), &[], None, true));
        thread::spawn(move || serve(listener, web));
        address
    }

    #[test]
    fn a_public_page_hides_what_it_was_not_told_to_show() {
        let status = br#"{"modules":{"php":{"version":"8.5","lib":"/opt/x.so"}},
            "connections":{"accepted":9,"active":2,"idle":1,"closed":6},"requests":{"total":40},
            "applications":{"blog":{"processes":{"running":2,"starting":0,"idle":1},"requests":{"active":1},"later":"x"},
            "secret":{"processes":{"running":1,"starting":0,"idle":1},"requests":{"active":0}}}}"#;
        let shown = public_status(status, &["blog".to_string(), "gone".to_string()]).unwrap();
        let shown: serde_json::Value = serde_json::from_slice(&shown).unwrap();
        assert_eq!(
            shown,
            serde_json::json!({
                "connections": {"accepted": 9, "active": 2, "idle": 1, "closed": 6},
                "requests": {"total": 40},
                "applications": {"blog": {"processes": {"running": 2, "starting": 0, "idle": 1}, "requests": {"active": 1}}},
            })
        );

        let (socket, seen) = fake_unitd::start();
        let name = socket.to_string();
        let web = Web::new(socket, Duration::from_secs(60), &[], Some(Vec::new()), false);
        let ask = |path: &str| {
            route(
                &Request {
                    method: "GET".to_string(),
                    path: path.to_string(),
                    host: Some("localhost".to_string()),
                    cross_site: false,
                },
                &web,
            )
            .unwrap()
        };
        assert!(!String::from_utf8_lossy(&ask("/about").body).contains(&name));
        assert_eq!(ask("/metrics").status, 404);
        assert_eq!(ask("/events").status, 404);
        // Two visitors within one interval cost unitd one request.
        assert_eq!(ask("/status").status, 200);
        assert_eq!(ask("/status").status, 200);
        assert_eq!(fake_unitd::requests(&seen), ["GET /status"]);

        // The reason of a failure can name a path of the machine.
        let nowhere = ControlSocket::try_from("unix:/nonexistent/secret.sock").unwrap();
        let web = Web::new(nowhere, Duration::from_secs(1), &[], Some(Vec::new()), false);
        assert_eq!(web.snapshot().unwrap_err(), "no answer");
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
        let (socket, seen) = fake_unitd::start();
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
        assert_eq!(fake_unitd::requests(&seen), ["GET /status", "GET /metrics"]);
    }

    #[test]
    fn it_refuses_what_it_does_not_serve() {
        let (socket, seen) = fake_unitd::start();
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

        assert!(fake_unitd::requests(&seen).is_empty());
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
        let (socket, seen) = fake_unitd::start();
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
        let requests = fake_unitd::requests(&seen).len();
        assert!((3..=4).contains(&requests), "{} requests", requests);
    }

    #[test]
    fn the_first_page_after_a_pause_waits_for_a_fresh_answer() {
        let feed = Feed::default();
        feed.lock().taken = Some(Instant::now());

        // Nobody listened: the answer is from before the pause.
        let first = Listening::start(&feed).unwrap();
        assert!(feed.lock().taken.is_none());

        // A second page shares the answer the first one got.
        feed.lock().taken = Some(Instant::now());
        let second = Listening::start(&feed).unwrap();
        assert!(feed.lock().taken.is_some());
        drop((first, second));
        assert_eq!(feed.lock().listeners, 0);
    }

    #[test]
    fn idle_pages_leave_room_for_the_page_itself() {
        let (socket, _seen) = fake_unitd::start();
        let address = start_web(socket);

        let mut held = Vec::new();
        for _ in 0..MAX_LISTENERS {
            let mut stream = TcpStream::connect(address).unwrap();
            stream
                .write_all(b"GET /events HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
                .unwrap();
            let mut first = [0u8; 15];
            stream.read_exact(&mut first).unwrap();
            assert_eq!(&first, b"HTTP/1.1 200 OK");
            held.push(stream);
        }
        let more = send(address, "GET /events HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        assert!(more.starts_with("HTTP/1.1 503 "), "{}", more);
        let page = send(address, "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        assert!(page.starts_with("HTTP/1.1 200 "), "{}", page);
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
