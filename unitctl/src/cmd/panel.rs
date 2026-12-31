//! `unitctl panel`: the page of `unitctl web` for the owner of the server,
//! with the configuration, the log and, when allowed, a few changes.
//!
//! The control socket gives full control: whoever may write any
//! configuration can start any program as the user of unitd, often root.  So
//! the page never passes a request on.  It asks for one of the actions
//! below, by name, and this file builds the request to unitd.
//!
//! - GET /status needs no key, as in `unitctl web`.
//! - The configuration and the log need the access key.  It is made at each
//!   start, printed once in the address, after "#", where a browser sends it
//!   to nobody.  The page sends it in a header of its own, which another
//!   site cannot set.
//! - A change needs the key and its name in --allow at the start.
//!
//! The panel listens on the loopback address only; from another machine it
//! is reached through ssh.
//!
//! The page of the project (--project) is served on the next port.  Another
//! port is another origin, so its scripts cannot read the key.

use crate::cmd::web::{self, json_answer, Answer, Request, Web};
use crate::log_digest::{self, Log};
use crate::unitctl::{Change, PanelArgs, UnitCtl};
use crate::unitctl_error::UnitctlError;
use crate::wait;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;
use unit_client_rs::control_socket_address::ControlSocket;
use unit_client_rs::unit_client::encode_path_segment;
use unit_client_rs::unitd_instance::UnitdInstance;

const PANEL_HTML: &str = include_str!("../../web/panel.html");
const PANEL_JS: &str = include_str!("../../web/panel.js");
const PANEL_CSS: &str = include_str!("../../web/panel.css");
// The rules of the advice, as the town of the project has them (freeunit-model,
// frontend/router-modules).  They run in the page, on the configuration it got.
const ENGINE_JS: &str = include_str!("../../web/advice/engine.js");
const ADVICE_JS: &str = include_str!("../../web/advice/advice.js");

/// Files of the project page, and the size of one.
const MAX_SITE_FILES: usize = 500;
const MAX_SITE_FILE: u64 = 8 * 1024 * 1024;

/// The answer to a change, or a status and what went wrong.
type Outcome = Result<Value, (u16, String)>;

pub(crate) struct Panel {
    key: String,
    log: Option<PathBuf>,
    allow: Vec<Change>,
    /// The address of the project page, or the port it is served on.
    project: Value,
    /// Held while a change compares the old value and writes the new one.
    changing: Mutex<()>,
}

pub fn cmd(cli: &UnitCtl, args: &PanelArgs) -> Result<(), UnitctlError> {
    let refuse = |message: String| UnitctlError::ServeError { message };

    if !args.web.listen.ip().is_loopback() {
        return Err(refuse(format!(
            "unitctl panel listens on this machine only, not on {}. Reach it from another one with \
             \"ssh -L 7080:127.0.0.1:7080 server\"",
            args.web.listen
        )));
    }
    let mut sockets = wait::wait_for_sockets(cli)?;
    if sockets.len() != 1 {
        return Err(refuse("unitctl panel shows one unitd: give -s once".to_string()));
    }
    let socket = sockets.remove(0);

    let (listener, address) = web::bind(args.web.listen)?;
    let project = match args.project.as_deref() {
        None => Value::Null,
        Some(url) if url.starts_with("https://") => json!({ "url": url }),
        Some(folder) => {
            let site =
                Site::open(Path::new(folder)).map_err(|error| refuse(format!("--project {}: {}", folder, error)))?;
            let port = if args.web.listen.port() == 0 {
                0
            } else {
                address
                    .port()
                    .checked_add(1)
                    .ok_or_else(|| refuse("no port is left for --project".to_string()))?
            };
            let (listener, address) = web::bind((address.ip(), port).into())?;
            let hosts = args.web.allow_hosts.clone();
            thread::spawn(move || web::serve_site(listener, site, &hosts));
            json!({ "port": address.port() })
        }
    };

    let key = new_key().map_err(|source| UnitctlError::IoError { source })?;
    println!("unitd at {}", socket);
    println!("Open http://{}/#key={}", address, key);
    if let Some(port) = project.get("port") {
        println!("The project page is on port {}", port);
    }
    let panel = Panel {
        key,
        log: args.log.clone().or_else(|| find_log(&socket)),
        allow: args.allow.clone(),
        project,
        changing: Mutex::new(()),
    };
    web::run(listener, socket, &args.web, Some(panel));
    Ok(())
}

/// The log of the running unitd that has this control socket.
fn find_log(socket: &ControlSocket) -> Option<PathBuf> {
    UnitdInstance::running_unitd_instances()
        .iter()
        .find(|instance| {
            instance
                .control_api_socket_address()
                .and_then(|address| ControlSocket::try_from(address.as_str()).ok())
                .is_some_and(|address| address.to_string() == socket.to_string())
        })
        .and_then(|instance| instance.log_path())
        .map(PathBuf::from)
}

fn new_key() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{:02x}", byte)).collect())
}

/// Compares without telling by the time taken where the keys differ.
fn same_key(given: &str, key: &str) -> bool {
    given.len() == key.len()
        && given
            .bytes()
            .zip(key.bytes())
            .fold(0, |differ, (one, other)| differ | (one ^ other))
            == 0
}

impl Panel {
    /// What the page may know before it has a key.
    pub(crate) fn about(&self) -> Value {
        json!({
            "allow": self.allow.iter().map(Change::name).collect::<Vec<_>>(),
            "log": self.log.is_some(),
            "project": self.project,
        })
    }

    pub(crate) fn file(path: &str) -> Option<(&'static str, &'static str)> {
        match path {
            "/" | "/index.html" => Some(("text/html; charset=utf-8", PANEL_HTML)),
            "/panel.js" => Some(("text/javascript; charset=utf-8", PANEL_JS)),
            "/engine.js" => Some(("text/javascript; charset=utf-8", ENGINE_JS)),
            "/advice.js" => Some(("text/javascript; charset=utf-8", ADVICE_JS)),
            "/panel.css" => Some(("text/css; charset=utf-8", PANEL_CSS)),
            _ => None,
        }
    }

    /// Answers a path under /api/.
    pub(crate) fn answer(&self, web: &Web, request: &Request) -> Answer {
        if !request.key.as_deref().is_some_and(|given| same_key(given, &self.key)) {
            return json_answer(401, json!({ "error": "The access key is missing or old." }));
        }
        match (request.method.as_str(), request.path()) {
            ("GET", "/api/config") => config(web),
            ("GET", "/api/log") => self.with_log(|log| Ok(log.groups())),
            ("GET", "/api/log/piece") => self.with_log(|log| {
                let at = request.query("at").and_then(log_digest::parse_time);
                let minutes = request.query("minutes").and_then(|text| text.parse::<u8>().ok());
                match (at, minutes) {
                    (Some(at), Some(minutes @ 1..=60)) => Ok(log.piece(at, minutes.into())),
                    _ => Err("at and minutes (1 to 60) are needed"),
                }
            }),
            ("POST", "/api/restart") => self.change(Change::Restart, web, request, restart),
            ("POST", "/api/processes") => self.change(Change::Processes, web, request, processes),
            _ => json_answer(404, json!({ "error": "Not found" })),
        }
    }

    fn with_log(&self, make: impl FnOnce(&Log) -> Result<Value, &'static str>) -> Answer {
        let Some(path) = &self.log else {
            return json_answer(
                404,
                json!({ "error": "The log file is not known. Start unitctl panel with --log FILE." }),
            );
        };
        match Log::read(path) {
            Ok(log) => match make(&log) {
                Ok(value) => json_answer(200, value),
                Err(error) => json_answer(400, json!({ "error": error })),
            },
            Err(error) => json_answer(
                502,
                json!({ "error": format!("Cannot read {}: {}", path.display(), error) }),
            ),
        }
    }

    fn change(&self, change: Change, web: &Web, request: &Request, make: fn(&Web, &str, &Value) -> Outcome) -> Answer {
        if !self.allow.contains(&change) {
            return json_answer(
                403,
                json!({ "error": format!("Not allowed. Start unitctl panel with --allow {}.", change.name()) }),
            );
        }
        let body: Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let Some(app) = body["app"].as_str().filter(|app| !app.is_empty()) else {
            return json_answer(400, json!({ "error": "The name of the application is missing." }));
        };
        let _one_at_a_time = self.changing.lock().unwrap_or_else(PoisonError::into_inner);
        let result = make(web, app, &body);
        // The terminal, or the journal of the service, keeps a record.
        eprintln!(
            "unitctl panel: {} {:?} {}: {}",
            change.name(),
            app,
            body.get("processes").unwrap_or(&Value::Null),
            match &result {
                Ok(_) => "done",
                Err((_, error)) => error,
            }
        );
        match result {
            Ok(value) => json_answer(200, value),
            Err((status, error)) => json_answer(status, json!({ "error": error })),
        }
    }
}

fn get_json(web: &Web, path: &str) -> Result<Value, String> {
    let body = web::get(&web.socket, path)?;
    serde_json::from_slice(&body).map_err(|error| error.to_string())
}

fn config(web: &Web) -> Answer {
    let mut config = match get_json(web, "/config") {
        Ok(config) => config,
        Err(error) => return json_answer(502, json!({ "error": error })),
    };
    hide_secrets(&mut config);

    // Only the names and the end of each certificate.
    let certificates: Vec<Value> = match get_json(web, "/certificates") {
        Ok(Value::Object(list)) => list
            .iter()
            .map(|(name, bundle)| json!({ "name": name, "until": bundle["chain"][0]["validity"]["until"] }))
            .collect(),
        _ => Vec::new(),
    };
    json_answer(200, json!({ "config": config, "certificates": certificates }))
}

/// Replaces the values that often hold passwords and keys.  The names stay,
/// so the owner sees what is set.
fn hide_secrets(value: &mut Value) {
    fn hide_all(value: &mut Value) {
        match value {
            Value::Object(members) => members.values_mut().for_each(hide_all),
            Value::Array(items) => items.iter_mut().for_each(hide_all),
            other => *other = json!("•••"),
        }
    }
    match value {
        Value::Object(members) => {
            for (name, value) in members.iter_mut() {
                let hidden = matches!(
                    name.as_str(),
                    "environment" | "cookies" | "headers" | "arguments" | "query"
                );
                if hidden || (log_digest::names_a_secret(name) && value.is_string()) {
                    hide_all(value);
                } else {
                    hide_secrets(value);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(hide_secrets),
        _ => {}
    }
}

fn restart(web: &Web, app: &str, _body: &Value) -> Outcome {
    let path = format!("/control/applications/{}/restart", encode_path_segment(app));
    web::get(&web.socket, &path).map_err(|error| (502, error))?;
    Ok(json!({ "done": true }))
}

/// A value of "processes" the page may write: null (the default of unitd), a
/// number, or an object of its three numbers.
fn is_processes(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Object(members) => {
            !members.is_empty()
                && members
                    .iter()
                    .all(|(name, value)| matches!(name.as_str(), "max" | "spare" | "idle_timeout") && value.is_u64())
        }
        other => other.is_u64(),
    }
}

/// Writes "processes" of one application, if it still is what the page has
/// shown.
fn processes(web: &Web, app: &str, body: &Value) -> Outcome {
    let (Some(was), Some(new)) = (body.get("was"), body.get("processes")) else {
        return Err((400, "The old or the new value is missing.".to_string()));
    };
    if !is_processes(new) {
        return Err((400, "Only whole numbers are possible here.".to_string()));
    }

    let applications = get_json(web, "/config/applications").map_err(|error| (502, error))?;
    let Some(application) = applications.get(app) else {
        return Err((404, "There is no such application.".to_string()));
    };
    let current = application.get("processes").unwrap_or(&Value::Null);
    if current != was {
        return Err((409, "Somebody changed it meanwhile. Load the page again.".to_string()));
    }
    if current == new {
        return Ok(json!({ "was": was }));
    }

    let path = format!("/config/applications/{}/processes", encode_path_segment(app));
    if new.is_null() {
        web::send(&web.socket, "DELETE", &path, b"")
    } else {
        web::send(&web.socket, "PUT", &path, new.to_string().as_bytes())
    }
    .map_err(|error| (422, error))?;
    Ok(json!({ "was": was }))
}

/// The files of one folder.  The names are read once, at the start: a
/// request can only name one of them, so no path leads out of the folder.
pub(crate) struct Site {
    folder: PathBuf,
    names: BTreeSet<String>,
}

impl Site {
    fn open(folder: &Path) -> Result<Site, String> {
        let folder = folder.canonicalize().map_err(|error| error.to_string())?;
        let mut names = BTreeSet::new();
        // Neither hidden files nor links: a link can lead anywhere.
        let entries = walkdir::WalkDir::new(&folder)
            .follow_links(false)
            .into_iter()
            .filter_entry(|entry| entry.depth() == 0 || !entry.file_name().to_string_lossy().starts_with('.'));
        for entry in entries {
            let entry = entry.map_err(|error| error.to_string())?;
            if !entry.file_type().is_file() {
                continue;
            }
            if let Some(name) = entry.path().strip_prefix(&folder).ok().and_then(Path::to_str) {
                names.insert(name.to_string());
            }
            if names.len() > MAX_SITE_FILES {
                return Err(format!("it has more than {} files", MAX_SITE_FILES));
            }
        }
        if !names.contains("index.html") {
            return Err("it has no index.html".to_string());
        }
        Ok(Site { folder, names })
    }

    pub(crate) fn read(&self, path: &str) -> Option<(&'static str, Vec<u8>)> {
        let name = match path.strip_prefix('/')? {
            "" => "index.html".to_string(),
            folder if folder.ends_with('/') => format!("{}index.html", folder),
            name => name.to_string(),
        };
        let name = self.names.get(&name)?;
        let content_type = match name.rsplit('.').next()? {
            "html" => "text/html; charset=utf-8",
            "js" | "mjs" => "text/javascript; charset=utf-8",
            "css" => "text/css; charset=utf-8",
            "json" => "application/json",
            "svg" => "image/svg+xml",
            "png" => "image/png",
            "webp" => "image/webp",
            _ => return None,
        };
        let path = self.folder.join(name);
        // The file may have become a link since the start.
        if !path.symlink_metadata().ok()?.is_file() {
            return None;
        }
        let mut body = Vec::new();
        File::open(path).ok()?.take(MAX_SITE_FILE).read_to_end(&mut body).ok()?;
        Some((content_type, body))
    }
}

/// How long the browser may wait for a change: unitd starts the new
/// processes before it answers.
pub(crate) const CHANGE_TIMEOUT: Duration = Duration::from_secs(30);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::web::tests::{send, start_web};
    use crate::fake_unitd;

    fn panel(allow: &[Change]) -> Panel {
        Panel {
            key: "k".repeat(64),
            log: None,
            allow: allow.to_vec(),
            project: Value::Null,
            changing: Mutex::new(()),
        }
    }

    fn post(path: &str, key: &str, body: &str) -> String {
        format!(
            "POST {} HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Panel-Key: {}\r\nContent-Length: {}\r\n\r\n{}",
            path,
            key,
            body.len(),
            body
        )
    }

    #[test]
    fn the_key_opens_the_configuration() {
        let (socket, seen) = fake_unitd::start();
        let address = start_web(socket, Some(panel(&[])));
        let get = |path: &str, extra: &str| {
            send(
                address,
                &format!("GET {} HTTP/1.1\r\nHost: 127.0.0.1\r\n{}\r\n", path, extra),
            )
        };

        assert!(get("/", "").contains("panel.js"));
        assert!(get("/advice.js", "").contains("const ADVISE"));
        assert!(get("/windows", "").contains("app.js"));
        assert!(get("/status", "").starts_with("HTTP/1.1 200 "));
        for path in ["/api/config", "/api/log", "/api/nothing"] {
            assert!(get(path, "").starts_with("HTTP/1.1 401 "), "{}", path);
            assert!(get(path, "X-Panel-Key: kkk\r\n").starts_with("HTTP/1.1 401 "));
        }
        assert_eq!(fake_unitd::requests(&seen), ["GET /status"]);

        let key = format!("X-Panel-Key: {}\r\n", "k".repeat(64));
        assert!(get("/api/config", &key).contains("applications/blog"));
        let foreign = format!("{}Sec-Fetch-Site: cross-site\r\n", key);
        assert!(get("/api/config", &foreign).starts_with("HTTP/1.1 403 "));
        assert!(get("/api/log", &key).starts_with("HTTP/1.1 404 "));
        assert!(get("/config", &key).starts_with("HTTP/1.1 404 "));
    }

    #[test]
    fn a_change_needs_the_key_and_the_permission() {
        let (socket, seen) = fake_unitd::start();
        let key = "k".repeat(64);
        let body = "{\"app\": \"blog\", \"was\": null, \"processes\": 2}";

        let strict = start_web(socket.clone(), Some(panel(&[Change::Processes])));
        assert!(send(strict, &post("/api/restart", &key, body)).starts_with("HTTP/1.1 403 "));
        assert!(send(strict, &post("/api/processes", "", body)).starts_with("HTTP/1.1 401 "));
        assert!(fake_unitd::requests(&seen).is_empty());

        let open = start_web(socket, Some(panel(&[Change::Restart])));
        assert!(send(open, &post("/api/restart", &key, body)).starts_with("HTTP/1.1 200 "));
        assert!(send(open, &post("/api/restart", &key, "{}")).starts_with("HTTP/1.1 400 "));
        assert_eq!(fake_unitd::requests(&seen), ["GET /control/applications/blog/restart"]);
    }

    #[test]
    fn web_without_a_panel_has_none_of_it() {
        let (socket, _seen) = fake_unitd::start();
        let address = start_web(socket, None);
        let answer = send(
            address,
            "GET /api/config HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Panel-Key: \r\n\r\n",
        );
        assert!(answer.starts_with("HTTP/1.1 404 "), "{}", answer);
        assert!(send(address, &post("/api/restart", "", "{}")).starts_with("HTTP/1.1 405 "));
    }

    #[test]
    fn only_numbers_are_processes() {
        for good in [json!(null), json!(3), json!({"max": 4, "spare": 0, "idle_timeout": 20})] {
            assert!(is_processes(&good), "{}", good);
        }
        for bad in [
            json!(-1),
            json!("3"),
            json!({}),
            json!({"max": "4"}),
            json!({"executable": 1}),
            json!([1]),
        ] {
            assert!(!is_processes(&bad), "{}", bad);
        }
    }

    #[test]
    fn values_that_hold_secrets_are_hidden() {
        let mut config = json!({
            "routes": [{"match": {"cookies": {"key": "s1"}, "uri": "/a"}, "action": {"pass": "applications/x"}}],
            "applications": {"x": {"environment": {"DB": "s2"}, "options": {"admin": {"db_password": "s3"}}, "processes": 2}}
        });
        hide_secrets(&mut config);
        let text = config.to_string();
        for secret in ["s1", "s2", "s3"] {
            assert!(!text.contains(secret), "{}", text);
        }
        assert!(text.contains("\"pass\":\"applications/x\"") && text.contains("\"DB\""));
    }

    #[test]
    fn a_site_serves_its_own_files_only() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("index.html"), "page").unwrap();
        std::fs::write(folder.path().join(".key"), "secret").unwrap();
        std::fs::create_dir(folder.path().join("lang")).unwrap();
        std::fs::write(folder.path().join("lang/ru.json"), "{}").unwrap();
        std::os::unix::fs::symlink("/etc/hostname", folder.path().join("link.json")).unwrap();

        let site = Site::open(folder.path()).unwrap();
        assert_eq!(site.read("/").unwrap().1, b"page");
        assert_eq!(site.read("/lang/ru.json").unwrap().0, "application/json");
        for path in [
            "/.key",
            "/link.json",
            "/../etc/passwd",
            "/lang/../.key",
            "//etc/passwd",
            "",
        ] {
            assert!(site.read(path).is_none(), "{}", path);
        }
        assert!(Site::open(&folder.path().join("lang")).is_err());
    }
}
