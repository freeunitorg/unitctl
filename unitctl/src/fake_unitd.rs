//! A stand-in for the control API of unitd, for the tests of `unitctl web`
//! and `unitctl mcp`: a TCP listener on 127.0.0.1 that answers a few paths
//! the way unitd does and records each request it gets.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use unit_client_rs::control_socket_address::ControlSocket;

pub(crate) const STATUS: &str =
    "{\n  \"connections\": {\"accepted\": 1, \"active\": 1, \"idle\": 0, \"closed\": 0},\n  \
                                 \"requests\": {\"total\": 1},\n  \"applications\": {}\n}";
pub(crate) const CONFIG: &str = "{\"listeners\": {\"127.0.0.1:8080\": {\"pass\": \"applications/blog\"}}, \
                                 \"applications\": {\"blog\": {\"type\": \"python\", \"path\": \"/srv/blog\"}}}";

/// One request as the fake got it: "METHOD /path" and the body.
pub(crate) type Seen = Arc<Mutex<Vec<(String, String)>>>;

/// Starts the fake and returns its address and what it has seen.
pub(crate) fn start() -> (ControlSocket, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);

    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            if reader.read_line(&mut line).is_err() {
                continue;
            }
            let mut length = 0;
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                    break;
                }
                if let Some((name, value)) = header.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
            }
            let mut body = vec![0u8; length];
            let _ = reader.read_exact(&mut body);

            let mut words = line.split(' ');
            let request = format!("{} {}", words.next().unwrap_or(""), words.next().unwrap_or(""));
            log.lock()
                .unwrap()
                .push((request.clone(), String::from_utf8_lossy(&body).into_owned()));

            let success = "{\"success\": \"Reconfiguration done.\"}";
            let (status, answer) = match request.as_str() {
                "GET /status" => ("200 OK", STATUS),
                "GET /metrics" => ("200 OK", "unit_requests_total 1\n"),
                "GET /config" => ("200 OK", CONFIG),
                "GET /config/listeners" => ("200 OK", "{\"127.0.0.1:8080\": {\"pass\": \"applications/blog\"}}"),
                "GET /config/applications/blog/type" => ("200 OK", "\"python\""),
                "PUT /config/listeners" if body.starts_with(b"{") => ("200 OK", success),
                "PUT /config/listeners" => (
                    "400 Bad Request",
                    "{\"error\": \"Invalid configuration.\", \"detail\": \"The \\\"listeners\\\" value must be an object.\"}",
                ),
                "DELETE /config/applications/blog" => ("200 OK", success),
                "GET /control/applications/blog/restart" => ("200 OK", "{\"success\": \"Ok\"}"),
                _ => ("404 Not Found", "{\"error\": \"Value doesn't exist.\"}"),
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                status,
                answer.len(),
                answer
            );
        }
    });

    (
        ControlSocket::try_from(format!("http://{}", address).as_str()).unwrap(),
        seen,
    )
}

/// The requests the fake has seen, without their bodies.
pub(crate) fn requests(seen: &Seen) -> Vec<String> {
    seen.lock()
        .unwrap()
        .iter()
        .map(|(request, _)| request.clone())
        .collect()
}
