//! A very small HTTP/1.1 GET client for `http://127.0.0.1:port/json/*`.
//!
//! Chrome's debugging port serves a few JSON documents over plain HTTP:
//! `/json/version` (browser and protocol version, the browser's WebSocket
//! URL) and `/json/list` (open targets). This fetches one of them. Only
//! loopback addresses are accepted: a debugging port should never be
//! reachable from a network, and this client refuses to try.

use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

/// What `/json/version` reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub browser: String,
    pub protocol_version: String,
    pub web_socket_debugger_url: String,
    pub user_agent: String,
}

/// Why the HTTP endpoint could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpError(pub String);

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for HttpError {}

fn is_loopback(host: &str) -> bool {
    host == "localhost" || host == "127.0.0.1" || host == "::1" || host.starts_with("127.")
}

/// GET `http://host:port/path` and parse the JSON body.
pub fn get_json(host: &str, port: u16, path: &str, timeout: Duration) -> Result<Value, HttpError> {
    if !is_loopback(host) {
        return Err(HttpError(format!(
            "refusing to talk to a debugging endpoint on {host}: only loopback is allowed"
        )));
    }
    let mut stream = TcpStream::connect((host, port))
        .map_err(|e| HttpError(format!("connect {host}:{port}: {e}")))?;
    stream.set_read_timeout(Some(timeout)).ok();
    stream.set_write_timeout(Some(timeout)).ok();
    let request =
        format!("GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .map_err(|e| HttpError(e.to_string()))?;
    let mut raw = Vec::new();
    // Read the head byte by byte (it is tiny), then exactly Content-Length
    // bytes: Chrome keeps the connection open, so reading to end-of-stream
    // would block until the timeout.
    let mut byte = [0u8; 1];
    let head_end = loop {
        stream
            .read_exact(&mut byte)
            .map_err(|e| HttpError(e.to_string()))?;
        raw.push(byte[0]);
        let n = raw.len();
        if n >= 4 && &raw[n - 4..] == b"\r\n\r\n" {
            break n - 4;
        }
        if n > 64 * 1024 {
            return Err(HttpError("header too large".into()));
        }
    };
    let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
    let status = head.lines().next().unwrap_or_default();
    if !status.contains(" 200 ") {
        return Err(HttpError(format!("{path}: {status}")));
    }
    let content_length: usize = head
        .lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; content_length];
    stream
        .read_exact(&mut body)
        .map_err(|e| HttpError(e.to_string()))?;
    serde_json::from_slice(&body).map_err(|e| HttpError(format!("{path}: body is not JSON: {e}")))
}

/// Read `/json/version`.
pub fn version(host: &str, port: u16, timeout: Duration) -> Result<Version, HttpError> {
    let v = get_json(host, port, "/json/version", timeout)?;
    let s = |k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let web_socket_debugger_url = s("webSocketDebuggerUrl");
    if web_socket_debugger_url.is_empty() {
        return Err(HttpError(
            "/json/version has no webSocketDebuggerUrl".into(),
        ));
    }
    Ok(Version {
        browser: s("Browser"),
        protocol_version: s("Protocol-Version"),
        web_socket_debugger_url,
        user_agent: s("User-Agent"),
    })
}
