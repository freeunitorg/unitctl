//! `unitctl mcp`: unitctl as a Model Context Protocol server on stdio, so
//! that an agent can read, and when allowed change, the state of unitd.
//!
//! The client starts `unitctl mcp` and talks to it over its standard
//! streams: one JSON-RPC message per line on stdin, one answer per line on
//! stdout, logs on stderr.  Requests are answered one at a time, in order.
//! No async runtime: a request is a few milliseconds of work.
//!
//! It is "dual-era", as revision 2026-07-28 of the protocol calls it.  A
//! client of 2026-07-28 names the protocol version in the `_meta` of every
//! request and may ask `server/discover` first; a client of 2025-11-25 or
//! earlier opens with `initialize`.  The same tools serve both.
//!
//! Three tools only read: unitd_instances, unitd_status and unitd_config.
//! The three that change unitd, unitd_config_set, unitd_config_delete and
//! unitd_app_restart, exist only when unitctl mcp was started with
//! --allow-changes; a client cannot turn them on, and without the flag they
//! are not even listed.  Each change is logged on stderr.
//!
//! Each call finds unitd anew, the way the other commands do, so a unitd
//! that restarted is found again; with several, the tool takes the pid of
//! one.  Status comes from the read-only status socket when unitd has one.

use crate::unitctl::{McpArgs, UnitCtl};
use crate::unitctl_error::UnitctlError;
use crate::wait::{choose_socket, SocketUse};
use serde_json::{json, Map, Value};
use std::io::{self, BufRead, Write};
use std::time::Duration;
use unit_client_rs::control_socket_address::ControlSocket;
use unit_client_rs::unit_client::{encode_path_segment, UnitClient};
use unit_client_rs::unitd_instance::UnitdInstance;

/// The revision served statelessly, with the version in each request.
const MODERN: &str = "2026-07-28";
/// The revisions served after `initialize`, newest first.  Not 2025-03-26
/// and older: they require JSON-RPC batches, which this server does not
/// take.
const LEGACY: [&str; 2] = ["2025-11-25", "2025-06-18"];
/// The longest message taken.  A configuration sent with
/// unitd_config_set is the only big one.
const MAX_MESSAGE: usize = 8 * 1024 * 1024;
/// How long unitd has to answer one request.
const UNITD_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a client may keep the tool list: it does not change while the
/// process runs.
const LIST_TTL_MS: u64 = 3_600_000;

/// The tools offered only with --allow-changes.
const CHANGING_TOOLS: [&str; 3] = ["unitd_config_set", "unitd_config_delete", "unitd_app_restart"];

const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const META_SERVER: &str = "io.modelcontextprotocol/serverInfo";

const INSTRUCTIONS: &str = "Reads the state of FreeUnit (unitd), the application server, on this machine. \
    unitd_instances lists the running unitd with their pids, versions and sockets; unitd_status shows \
    the load (connections, requests, and per application the processes and active requests); \
    unitd_config shows the configuration or a part of it. When several unitd run, pass the pid of \
    one. Tools that change unitd are offered only when the person started unitctl mcp with \
    --allow-changes.";

pub fn cmd(cli: &UnitCtl, args: &McpArgs) -> Result<(), UnitctlError> {
    let socket = match cli.control_socket_addresses.as_deref() {
        None => None,
        Some([socket]) => Some(socket.clone()),
        Some(_) => {
            return Err(UnitctlError::ServeError {
                message: "unitctl mcp talks to one unitd: give -s once, or leave it out and pass a pid to the tools"
                    .to_string(),
            })
        }
    };
    eprintln!(
        "unitctl mcp: serving MCP on stdin and stdout, {}",
        if args.allow_changes {
            "with the tools that change unitd (--allow-changes)"
        } else {
            "read-only"
        }
    );

    let mut server = Server {
        socket,
        allow_changes: args.allow_changes,
        initialized: false,
    };
    server
        .run(&mut io::stdin().lock(), &mut io::stdout().lock())
        .map_err(|source| UnitctlError::IoError { source })
}

struct Server {
    /// The socket given with -s; None to discover unitd on each call.
    socket: Option<ControlSocket>,
    allow_changes: bool,
    /// A legacy client has sent `initialize`.
    initialized: bool,
}

/// A JSON-RPC error: code and message.
struct RpcError(i64, String, Option<Value>);

impl RpcError {
    fn new(code: i64, message: impl Into<String>) -> Self {
        RpcError(code, message.into(), None)
    }
}

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;

impl Server {
    fn run(&mut self, input: &mut impl BufRead, output: &mut impl Write) -> io::Result<()> {
        while let Some(message) = read_message(input)? {
            let answer = match message {
                Some(message) => self.handle(&message),
                None => Some(error_answer(
                    None,
                    RpcError::new(INVALID_REQUEST, format!("A message is at most {} bytes", MAX_MESSAGE)),
                )),
            };
            if let Some(answer) = answer {
                // serde_json writes no raw line break: one message, one line.
                serde_json::to_writer(&mut *output, &answer)?;
                output.write_all(b"\n")?;
                output.flush()?;
            }
        }
        Ok(())
    }

    /// The answer to one message, or None for a notification.
    fn handle(&mut self, message: &[u8]) -> Option<Value> {
        let message: Value = match serde_json::from_slice(message) {
            Ok(message) => message,
            Err(error) => return Some(error_answer(None, RpcError::new(PARSE_ERROR, error.to_string()))),
        };
        let Value::Object(message) = message else {
            return Some(error_answer(
                None,
                RpcError::new(
                    INVALID_REQUEST,
                    "A message is one JSON-RPC object; batches are not supported",
                ),
            ));
        };

        let Some(id) = message.get("id") else {
            // A notification: initialized, cancelled.  Nothing to answer, and
            // a request is never long enough here to be worth cancelling.
            return None;
        };
        if !message.contains_key("method") && (message.contains_key("result") || message.contains_key("error")) {
            // A response: this server sends no requests, so there is none to
            // match it to.
            return None;
        }
        // An id the request cannot carry is not echoed back.
        let echo = (id.is_string() || id.is_i64() || id.is_u64()).then(|| id.clone());
        let method = message.get("method").and_then(Value::as_str);
        let (Some(id), Some(method), Some("2.0")) = (&echo, method, message.get("jsonrpc").and_then(Value::as_str))
        else {
            return Some(error_answer(
                echo,
                RpcError::new(INVALID_REQUEST, "Not a JSON-RPC 2.0 request"),
            ));
        };

        let params = match message.get("params") {
            None => Map::new(),
            Some(Value::Object(params)) => params.clone(),
            Some(_) => {
                return Some(error_answer(
                    echo,
                    RpcError::new(INVALID_PARAMS, "params is not an object"),
                ))
            }
        };
        Some(match self.request(method, &params) {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(error) => error_answer(echo, error),
        })
    }

    fn request(&mut self, method: &str, params: &Map<String, Value>) -> Result<Value, RpcError> {
        let meta = params.get("_meta");
        let modern = match meta.and_then(|meta| meta.get(META_VERSION)) {
            None => false,
            Some(Value::String(version)) if version == MODERN => true,
            Some(Value::String(requested)) => {
                return Err(RpcError(
                    UNSUPPORTED_PROTOCOL_VERSION,
                    "Unsupported protocol version".to_string(),
                    Some(json!({ "supported": supported_versions(), "requested": requested })),
                ))
            }
            Some(_) => {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    format!("_meta \"{}\" is not a string", META_VERSION),
                ))
            }
        };
        // 2026-07-28 requires the capabilities on every request; a request
        // without them is malformed.
        if modern
            && !meta
                .and_then(|meta| meta.get(META_CAPABILITIES))
                .is_some_and(Value::is_object)
        {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!("_meta \"{}\" is missing or not an object", META_CAPABILITIES),
            ));
        }

        let mut result = match method {
            // Removed in 2026-07-28, and a request of that revision cannot
            // make the process legacy.
            "initialize" | "ping" if modern => Err(RpcError::new(
                METHOD_NOT_FOUND,
                format!("{} is not part of MCP {}", method, MODERN),
            )),
            "initialize" => self.initialize(params),
            "server/discover" => Ok(json!({
                "supportedVersions": supported_versions(),
                "capabilities": { "tools": {} },
                "instructions": INSTRUCTIONS,
                "ttlMs": LIST_TTL_MS,
                "cacheScope": "private",
            })),
            "ping" => Ok(json!({})),
            _ if !modern && !self.initialized => Err(RpcError::new(
                INVALID_PARAMS,
                format!(
                    "Name the protocol version in _meta \"{}\" ({}), or send initialize first ({})",
                    META_VERSION, MODERN, LEGACY[0]
                ),
            )),
            "tools/list" => Ok(json!({
                "tools": self.tools(),
                "ttlMs": LIST_TTL_MS,
                "cacheScope": "private",
            })),
            "tools/call" => self.call(params),
            _ => Err(RpcError::new(METHOD_NOT_FOUND, format!("Unknown method {}", method))),
        }?;

        // Every result of 2026-07-28 says it is complete; a legacy client
        // ignores the member.
        result["resultType"] = json!("complete");
        if modern {
            result["_meta"] = json!({ META_SERVER: server_info() });
        }
        Ok(result)
    }

    fn initialize(&mut self, params: &Map<String, Value>) -> Result<Value, RpcError> {
        // The client names the version it wants; a server that does not
        // know it answers with the newest one it has, and the client decides.
        let requested = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let version = LEGACY
            .iter()
            .find(|version| **version == requested)
            .unwrap_or(&LEGACY[0]);
        self.initialized = true;
        Ok(json!({
            "protocolVersion": version,
            "capabilities": { "tools": {} },
            "serverInfo": server_info(),
            "instructions": INSTRUCTIONS,
        }))
    }

    fn tools(&self) -> Vec<Value> {
        let pid = json!({
            "type": "integer",
            "minimum": 1,
            "description": "The pid of the unitd main process, as unitd_instances shows it. \
                            Needed only when several unitd run."
        });
        let path = |description: &str| json!({ "type": "string", "description": description });
        let read_only = json!({ "readOnlyHint": true, "openWorldHint": false });

        let mut tools = vec![
            json!({
                "name": "unitd_instances",
                "title": "Running unitd",
                "description": "Lists the unitd processes and containers running on this machine: pid, \
                                version, owner, control socket, read-only status socket, runtime flags \
                                and build options.",
                "inputSchema": { "type": "object", "additionalProperties": false },
                "annotations": read_only,
            }),
            json!({
                "name": "unitd_status",
                "title": "Load of unitd",
                "description": "The status of unitd: connections (accepted, active, idle, closed), the \
                                request count and, for each application, its processes (running, \
                                starting, idle) and active requests. Read from the read-only status \
                                socket when unitd has one. Counters are totals since unitd started: \
                                call twice to get a rate.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "pid": pid },
                    "additionalProperties": false
                },
                "annotations": read_only,
            }),
            json!({
                "name": "unitd_config",
                "title": "Configuration of unitd",
                "description": "The configuration of unitd as JSON, or the part of it at path. It can \
                                hold secrets, such as the environment of an application.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "pid": pid,
                        "path": path("A path inside the configuration, such as \"listeners\" or \
                                      \"applications/blog/processes\". Empty or left out for all of it."),
                    },
                    "additionalProperties": false
                },
                "annotations": read_only,
            }),
        ];

        if self.allow_changes {
            let changes = json!({
                "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false
            });
            tools.push(json!({
                "name": "unitd_config_set",
                "title": "Set a part of the configuration",
                "description": "Replaces the value at path in the configuration of unitd, such as one \
                                listener or one application; not the whole configuration. unitd checks \
                                the result and refuses an invalid configuration, keeping the one it has. \
                                The change takes effect at once.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "pid": pid,
                        "path": path("Where the value goes, such as \"listeners/127.0.0.1:8080\". Not empty."),
                        "value": { "description": "The new value, any JSON." },
                    },
                    "required": ["path", "value"],
                    "additionalProperties": false
                },
                "annotations": changes,
            }));
            tools.push(json!({
                "name": "unitd_config_delete",
                "title": "Delete a part of the configuration",
                "description": "Deletes the value at path from the configuration of unitd. unitd refuses \
                                a deletion that leaves the configuration invalid, such as an application \
                                a listener still passes requests to.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "pid": pid,
                        "path": path("What to delete, such as \"applications/blog\". Not empty."),
                    },
                    "required": ["path"],
                    "additionalProperties": false
                },
                "annotations": changes,
            }));
            tools.push(json!({
                "name": "unitd_app_restart",
                "title": "Restart an application",
                "description": "Restarts the processes of one application: unitd starts new ones and \
                                stops the old ones.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "pid": pid,
                        "name": { "type": "string", "description": "The name of the application." },
                    },
                    "required": ["name"],
                    "additionalProperties": false
                },
                "annotations": {
                    "readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false
                },
            }));
        }
        tools
    }

    fn call(&self, params: &Map<String, Value>) -> Result<Value, RpcError> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "tools/call needs a name"))?;
        let arguments = match params.get("arguments") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(arguments)) => arguments.clone(),
            Some(_) => return Err(RpcError::new(INVALID_PARAMS, "arguments is not an object")),
        };

        // The definitions in tools() are the one list of tools and of the
        // arguments each takes.
        let Some(tool) = self.tools().into_iter().find(|tool| tool["name"] == name) else {
            return Err(RpcError::new(
                INVALID_PARAMS,
                if CHANGING_TOOLS.contains(&name) {
                    format!(
                        "Unknown tool {}: tools that change unitd need unitctl mcp --allow-changes",
                        name
                    )
                } else {
                    format!("Unknown tool {}", name)
                },
            ));
        };

        // A tool that fails tells the model why, in its result, so that it
        // can correct itself.
        Ok(tool_result(
            check_arguments(&tool, &arguments).and_then(|()| self.run_tool(name, &arguments)),
        ))
    }

    fn run_tool(&self, name: &str, arguments: &Map<String, Value>) -> Result<Value, String> {
        let pid = match arguments.get("pid") {
            None => None,
            Some(pid) => Some(
                pid.as_u64()
                    .filter(|pid| *pid > 0)
                    .ok_or("pid is not a positive integer")?,
            ),
        };
        let path = match arguments.get("path") {
            None => String::new(),
            Some(Value::String(path)) => config_path(path)?,
            Some(_) => return Err("path is not a string".to_string()),
        };

        match name {
            "unitd_instances" => {
                let instances = UnitdInstance::running_unitd_instances();
                serde_json::to_value(&instances).map_err(|error| error.to_string())
            }
            "unitd_status" => self.send(pid, SocketUse::Status, "GET", "/status", None),
            "unitd_config" => self.send(pid, SocketUse::Control, "GET", &format!("/config{}", path), None),
            "unitd_config_set" | "unitd_config_delete" if path.is_empty() => Err(format!(
                "{} needs a path inside the configuration: it does not replace or delete all of it",
                name
            )),
            "unitd_config_set" => {
                let value = arguments.get("value").ok_or("unitd_config_set needs a value")?;
                self.send(pid, SocketUse::Control, "PUT", &format!("/config{}", path), Some(value))
            }
            "unitd_config_delete" => self.send(pid, SocketUse::Control, "DELETE", &format!("/config{}", path), None),
            _ => {
                let name = arguments
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty() && *name != "." && *name != "..")
                    .ok_or("unitd_app_restart needs the name of an application")?;
                let path = format!("/control/applications/{}/restart", encode_path_segment(name));
                self.send(pid, SocketUse::Control, "GET", &path, None)
            }
        }
    }

    /// The socket of the unitd a call is about.
    fn socket(&self, pid: Option<u64>, socket_use: SocketUse) -> Result<ControlSocket, String> {
        if let Some(socket) = &self.socket {
            // Not ignored: the call would then act on another unitd than the
            // one it names.
            if pid.is_some() {
                return Err("unitctl mcp was started with -s and talks to that unitd only: leave out pid".to_string());
            }
            return Ok(socket.clone());
        }

        let instances = UnitdInstance::running_unitd_instances();
        let list = || {
            instances
                .iter()
                .map(UnitdInstance::summary)
                .collect::<Vec<String>>()
                .join("; ")
        };
        let instance = match pid {
            Some(pid) => instances
                .iter()
                .find(|instance| instance.process.process_id == pid)
                .ok_or_else(|| format!("No unitd with pid {}. Running: {}", pid, list()))?,
            None => match instances.as_slice() {
                [] => return Err("No unitd is running, or none this user may see".to_string()),
                [instance] => instance,
                _ => return Err(format!("Several unitd run; call again with the pid of one: {}", list())),
            },
        };
        choose_socket(
            instance.control_api_socket_address(),
            instance.status_socket_address(),
            socket_use,
        )
        .map_err(|error| error.to_string())
    }

    fn send(
        &self,
        pid: Option<u64>,
        socket_use: SocketUse,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, String> {
        let socket = self.socket(pid, socket_use)?;
        // What changes unitd is logged, once there is a socket to send it to.
        if method != "GET" || path.starts_with("/control/") {
            eprintln!("unitctl mcp: {} {}", method, path);
        }
        let body = body.map(Value::to_string).unwrap_or_default();
        let content_type = (!body.is_empty()).then_some("application/json");
        let answer = UnitClient::new(socket)
            .with_timeout(UNITD_TIMEOUT)
            .send_request_and_collect_body(method, path, content_type, body.as_bytes())
            .map_err(|error| error.to_string())?;
        // unitd answers JSON; anything else is passed on as text.
        Ok(serde_json::from_slice(&answer).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&answer).into())))
    }
}

/// Checks the arguments against the input schema of the tool: no
/// argument it does not name, and every one it requires.
fn check_arguments(tool: &Value, arguments: &Map<String, Value>) -> Result<(), String> {
    let name = tool["name"].as_str().unwrap_or_default();
    let schema = &tool["inputSchema"];
    let known = schema["properties"].as_object();
    if let Some(unknown) = arguments
        .keys()
        .find(|key| !known.is_some_and(|known| known.contains_key(*key)))
    {
        return Err(format!("{} takes no argument {}", name, unknown));
    }
    for required in schema["required"].as_array().into_iter().flatten() {
        let required = required.as_str().unwrap_or_default();
        if !arguments.contains_key(required) {
            return Err(format!("{} needs the argument {}", name, required));
        }
    }
    Ok(())
}

/// Reads one line.  None at the end of the input; Some(None) for a line
/// longer than MAX_MESSAGE, which is read to its end and dropped.
fn read_message(input: &mut impl BufRead) -> io::Result<Option<Option<Vec<u8>>>> {
    let mut line = Vec::new();
    let mut too_long = false;
    loop {
        let buffer = match input.fill_buf() {
            Ok(buffer) => buffer,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if buffer.is_empty() {
            return Ok(match (line.is_empty(), too_long) {
                (true, false) => None,
                (_, true) => Some(None),
                (false, false) => Some(Some(line)),
            });
        }
        let end = buffer.iter().position(|byte| *byte == b'\n');
        let part = &buffer[..end.unwrap_or(buffer.len())];
        if !too_long {
            if line.len() + part.len() > MAX_MESSAGE {
                too_long = true;
                line = Vec::new();
            } else {
                line.extend_from_slice(part);
            }
        }
        let consumed = end.map_or(buffer.len(), |end| end + 1);
        input.consume(consumed);

        if end.is_some() {
            if too_long {
                return Ok(Some(None));
            }
            // A blank line, or the CR of CRLF, is not a message.
            if line.iter().all(u8::is_ascii_whitespace) {
                line.clear();
                continue;
            }
            return Ok(Some(Some(line)));
        }
    }
}

/// "/a/b" for "a/b" or "/a/b/", each segment percent-encoded; "" for all
/// of the configuration.  "." and ".." are refused: the path is a path in
/// a JSON document, and nothing here should resolve it into another one.
fn config_path(path: &str) -> Result<String, String> {
    let mut encoded = String::new();
    for segment in path.split('/').filter(|segment| !segment.is_empty()) {
        if segment == "." || segment == ".." {
            return Err(format!("path {} has a \"{}\" segment", path, segment));
        }
        encoded.push('/');
        encoded.push_str(&encode_path_segment(segment));
    }
    Ok(encoded)
}

fn tool_result(result: Result<Value, String>) -> Value {
    match result {
        Ok(value) => {
            let text = serde_json::to_string_pretty(&value).unwrap_or_default();
            let mut result = json!({ "content": [{ "type": "text", "text": text }], "isError": false });
            // Clients of 2025-06-18 take only an object here.
            if value.is_object() {
                result["structuredContent"] = value;
            }
            result
        }
        Err(message) => json!({ "content": [{ "type": "text", "text": message }], "isError": true }),
    }
}

/// An error answer.  Without an id when the request had none that could be
/// read: the member is optional for errors, and null is no request id.
fn error_answer(id: Option<Value>, RpcError(code, message, data): RpcError) -> Value {
    let mut error = json!({ "code": code, "message": message });
    if let Some(data) = data {
        error["data"] = data;
    }
    let mut answer = json!({ "jsonrpc": "2.0", "error": error });
    if let Some(id) = id {
        answer["id"] = id;
    }
    answer
}

fn supported_versions() -> Vec<&'static str> {
    std::iter::once(MODERN).chain(LEGACY).collect()
}

fn server_info() -> Value {
    json!({ "name": "unitctl", "version": env!("CARGO_PKG_VERSION") })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_unitd;

    fn server(socket: Option<ControlSocket>, allow_changes: bool) -> Server {
        Server {
            socket,
            allow_changes,
            initialized: false,
        }
    }

    /// Sends the lines to the server and returns its answers, one per line.
    fn exchange(server: &mut Server, input: &str) -> Vec<Value> {
        let mut output = Vec::new();
        server.run(&mut input.as_bytes(), &mut output).unwrap();
        let output = String::from_utf8(output).unwrap();
        output.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }

    fn modern(id: u64, method: &str, params: Value) -> String {
        let mut params = params;
        params["_meta"] = json!({ META_VERSION: MODERN, "io.modelcontextprotocol/clientCapabilities": {} });
        format!(
            "{}\n",
            json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
        )
    }

    fn call(id: u64, name: &str, arguments: Value) -> String {
        modern(id, "tools/call", json!({ "name": name, "arguments": arguments }))
    }

    fn tool_names(answer: &Value) -> Vec<&str> {
        answer["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn a_legacy_client_initializes_and_lists_the_read_only_tools() {
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            "\n"
        );
        let answers = exchange(&mut server(None, false), input);
        assert_eq!(answers.len(), 2, "{:?}", answers);
        assert_eq!(answers[0]["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(answers[0]["result"]["serverInfo"]["name"], "unitctl");
        assert_eq!(answers[0]["result"]["capabilities"], json!({ "tools": {} }));
        assert_eq!(
            tool_names(&answers[1]),
            ["unitd_instances", "unitd_status", "unitd_config"]
        );
        assert!(answers[1]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tool| tool["annotations"]["readOnlyHint"] == true));
    }

    #[test]
    fn a_pid_is_refused_when_the_socket_was_given() {
        let (socket, _) = fake_unitd::start();
        let answers = exchange(
            &mut server(Some(socket), false),
            &call(1, "unitd_status", json!({ "pid": 1 })),
        );
        assert_eq!(answers[0]["result"]["isError"], true, "{}", answers[0]);
        assert!(answers[0].to_string().contains("leave out pid"), "{}", answers[0]);
    }

    #[test]
    fn an_unknown_legacy_version_gets_the_newest_one() {
        let input = r#"{"jsonrpc":"2.0","id":"a","method":"initialize","params":{"protocolVersion":"2099-01-01"}}"#;
        let answers = exchange(&mut server(None, false), input);
        assert_eq!(answers[0]["id"], "a");
        assert_eq!(answers[0]["result"]["protocolVersion"], LEGACY[0]);
    }

    #[test]
    fn a_modern_client_discovers_and_calls_without_a_handshake() {
        let (socket, seen) = fake_unitd::start();
        let mut server = server(Some(socket), false);
        let input = modern(1, "server/discover", json!({})) + &call(2, "unitd_status", json!({}));
        let answers = exchange(&mut server, &input);

        let discover = &answers[0]["result"];
        assert_eq!(discover["resultType"], "complete");
        assert_eq!(discover["supportedVersions"][0], MODERN);
        assert_eq!(discover["_meta"][META_SERVER]["name"], "unitctl");

        let status = &answers[1]["result"];
        assert_eq!(status["resultType"], "complete");
        assert_eq!(status["isError"], false);
        assert_eq!(status["structuredContent"]["requests"]["total"], 1);
        let text: Value = serde_json::from_str(status["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text, status["structuredContent"]);
        assert_eq!(fake_unitd::requests(&seen), ["GET /status"]);
    }

    #[test]
    fn a_version_it_does_not_speak_is_refused_with_the_ones_it_does() {
        let input = r#"{"jsonrpc":"2.0","id":7,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"1900-01-01"}}}"#;
        let answers = exchange(&mut server(None, false), input);
        let error = &answers[0]["error"];
        assert_eq!(error["code"], -32022);
        assert_eq!(error["data"]["requested"], "1900-01-01");
        assert_eq!(error["data"]["supported"][0], MODERN);
        assert_eq!(error["data"]["supported"][1], "2025-11-25");
    }

    #[test]
    fn without_a_version_or_initialize_a_call_is_refused() {
        let input = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
        let answers = exchange(&mut server(None, false), input);
        assert_eq!(answers[0]["error"]["code"], INVALID_PARAMS);
        assert!(answers[0]["error"]["message"].as_str().unwrap().contains("initialize"));
    }

    #[test]
    fn a_modern_request_needs_its_meta_and_no_handshake() {
        let mut server = server(None, false);
        let input = String::new()
            // No capabilities.
            + r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}}"#
            + "\n"
            // A version that is not a string.
            + r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":20260728}}}"#
            + "\n"
            // initialize and ping are gone in 2026-07-28 ...
            + &modern(3, "initialize", json!({ "protocolVersion": "2025-11-25" }))
            + &modern(4, "ping", json!({}))
            // ... and the initialize above did not make the process legacy.
            + r#"{"jsonrpc":"2.0","id":5,"method":"tools/list"}"#
            + "\n";
        let answers = exchange(&mut server, &input);
        let codes: Vec<&Value> = answers.iter().map(|answer| &answer["error"]["code"]).collect();
        assert_eq!(
            codes,
            [
                &json!(INVALID_PARAMS),
                &json!(INVALID_PARAMS),
                &json!(METHOD_NOT_FOUND),
                &json!(METHOD_NOT_FOUND),
                &json!(INVALID_PARAMS)
            ]
        );
        assert!(!server.initialized);
    }

    #[test]
    fn config_reads_a_path_and_refuses_dot_segments() {
        let (socket, seen) = fake_unitd::start();
        let mut server = server(Some(socket), false);
        let input = call(1, "unitd_config", json!({}))
            + &call(2, "unitd_config", json!({ "path": "/listeners/" }))
            + &call(3, "unitd_config", json!({ "path": "applications/blog/type" }))
            + &call(4, "unitd_config", json!({ "path": "listeners/../applications" }))
            + &call(5, "unitd_config", json!({ "path": "nothing" }));
        let answers = exchange(&mut server, &input);

        assert_eq!(
            answers[0]["result"]["structuredContent"]["applications"]["blog"]["type"],
            "python"
        );
        assert!(answers[1]["result"]["structuredContent"]["127.0.0.1:8080"].is_object());
        // A value that is not an object is only text.
        assert_eq!(answers[2]["result"]["content"][0]["text"], "\"python\"");
        assert!(answers[2]["result"].get("structuredContent").is_none());
        assert_eq!(answers[3]["result"]["isError"], true);
        assert_eq!(answers[4]["result"]["isError"], true);
        assert!(answers[4]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Value doesn't exist."));
        assert_eq!(
            fake_unitd::requests(&seen),
            [
                "GET /config",
                "GET /config/listeners",
                "GET /config/applications/blog/type",
                "GET /config/nothing"
            ]
        );
    }

    #[test]
    fn changing_tools_need_the_flag() {
        let (socket, seen) = fake_unitd::start();
        let mut read_only = server(Some(socket.clone()), false);
        let input = call(1, "unitd_config_set", json!({ "path": "listeners", "value": {} }))
            + &call(2, "unitd_config_delete", json!({ "path": "applications/blog" }))
            + &call(3, "unitd_app_restart", json!({ "name": "blog" }));
        for answer in exchange(&mut read_only, &input) {
            assert_eq!(answer["error"]["code"], INVALID_PARAMS, "{}", answer);
            assert!(answer["error"]["message"].as_str().unwrap().contains("--allow-changes"));
        }
        assert!(fake_unitd::requests(&seen).is_empty());

        let mut changing = server(Some(socket), true);
        let listed = exchange(&mut changing, &modern(1, "tools/list", json!({})));
        assert_eq!(
            tool_names(&listed[0]),
            [
                "unitd_instances",
                "unitd_status",
                "unitd_config",
                "unitd_config_set",
                "unitd_config_delete",
                "unitd_app_restart"
            ]
        );
        let input = call(1, "unitd_config_set", json!({ "path": "listeners", "value": {} }))
            + &call(
                2,
                "unitd_config_set",
                json!({ "path": "listeners", "value": "not an object" }),
            )
            + &call(3, "unitd_config_delete", json!({ "path": "applications/blog" }))
            + &call(4, "unitd_config_delete", json!({ "path": "/" }))
            + &call(5, "unitd_app_restart", json!({ "name": "blog" }))
            // Never the whole configuration, and never out of the path.
            + &call(6, "unitd_config_set", json!({ "value": {} }))
            + &call(7, "unitd_config_set", json!({ "path": "", "value": {} }))
            + &call(8, "unitd_app_restart", json!({ "name": ".." }))
            + &call(9, "unitd_config_delete", json!({}));
        let answers = exchange(&mut changing, &input);
        for answer in &answers[5..] {
            assert_eq!(answer["result"]["isError"], true, "{}", answer);
        }
        assert_eq!(
            answers[0]["result"]["structuredContent"]["success"],
            "Reconfiguration done."
        );
        // unitd's refusal reaches the model with its detail.
        assert_eq!(answers[1]["result"]["isError"], true);
        assert!(answers[1]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("must be an object"));
        assert_eq!(answers[2]["result"]["isError"], false);
        assert_eq!(answers[3]["result"]["isError"], true);
        assert_eq!(answers[4]["result"]["structuredContent"]["success"], "Ok");

        let seen = seen.lock().unwrap();
        let requests: Vec<(&str, &str)> = seen.iter().map(|(r, b)| (r.as_str(), b.as_str())).collect();
        assert_eq!(
            requests,
            [
                ("PUT /config/listeners", "{}"),
                ("PUT /config/listeners", "\"not an object\""),
                ("DELETE /config/applications/blog", ""),
                ("GET /control/applications/blog/restart", ""),
            ]
        );
    }

    #[test]
    fn bad_arguments_are_tool_errors_and_bad_calls_protocol_errors() {
        let mut server = server(None, false);
        let input = call(1, "unitd_status", json!({ "pid": 0 }))
            + &call(2, "unitd_status", json!({ "socket": "/tmp/x" }))
            + &call(3, "unitd_config", json!({ "path": 5 }))
            + &call(4, "no_such_tool", json!({}))
            + &modern(5, "tools/call", json!({ "arguments": {} }))
            + &modern(6, "resources/list", json!({}))
            + "{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":5}\n";
        let answers = exchange(&mut server, &input);
        for answer in &answers[..3] {
            assert_eq!(answer["result"]["isError"], true, "{}", answer);
        }
        assert_eq!(answers[3]["error"]["code"], INVALID_PARAMS);
        assert_eq!(answers[4]["error"]["code"], INVALID_PARAMS);
        assert_eq!(answers[5]["error"]["code"], METHOD_NOT_FOUND);
        assert_eq!(answers[6]["error"]["code"], INVALID_REQUEST);
        assert_eq!(answers[6]["id"], 7);
    }

    #[test]
    fn what_is_not_a_request_gets_the_right_answer_or_none() {
        let long = format!("{}\n", "x".repeat(MAX_MESSAGE + 1));
        let input = String::new()
            + "\n\r\n"
            + "not json\n"
            + "[{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}]\n"
            + "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\n"
            + "{\"jsonrpc\":\"1.0\",\"id\":2,\"method\":\"ping\"}\n"
            + "{\"jsonrpc\":\"2.0\",\"id\":{},\"method\":\"ping\"}\n"
            + &long
            + "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"ping\"}";
        let answers = exchange(&mut server(None, false), &input);
        // An id that could not be read is left out, not null.
        assert!(answers[0].get("id").is_none(), "{}", answers[0]);
        assert_eq!(answers[2]["id"], 2);
        assert!(answers[3].get("id").is_none(), "{}", answers[3]);
        let codes: Vec<&Value> = answers.iter().map(|answer| &answer["error"]["code"]).collect();
        assert_eq!(
            codes,
            [
                &json!(PARSE_ERROR),
                &json!(INVALID_REQUEST),
                &json!(INVALID_REQUEST),
                &json!(INVALID_REQUEST),
                &json!(INVALID_REQUEST),
                &Value::Null
            ]
        );
        // The last line has no line break and is still a message.
        assert_eq!(answers[5]["id"], 3);
        assert!(answers[5]["result"].is_object());
    }

    #[test]
    fn config_paths() {
        assert_eq!(config_path("").unwrap(), "");
        assert_eq!(config_path("/").unwrap(), "");
        assert_eq!(
            config_path("listeners/127.0.0.1:8080").unwrap(),
            "/listeners/127.0.0.1%3A8080"
        );
        assert_eq!(config_path("routes/0").unwrap(), "/routes/0");
        assert_eq!(config_path("a b/c?d").unwrap(), "/a%20b/c%3Fd");
        assert!(config_path("a/./b").is_err());
        assert!(config_path("..").is_err());
    }
}
