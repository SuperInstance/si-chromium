//! The DevTools Protocol connection: JSON-RPC 2.0 messages over a
//! WebSocket, with sessions.
//!
//! Chrome's debugging endpoint is a browser-level WebSocket. A client
//! creates a page (`Target.createTarget`), attaches to it
//! (`Target.attachToTarget` with `flatten: true`) and from then on sends
//! every command with that attachment's `sessionId`, all on the same
//! socket. Responses carry the id of the request they answer; everything
//! else without an id is an event.
//!
//! [`Connection`] is synchronous and has one request in flight at a time.
//! Events that arrive meanwhile are queued for [`Connection::next_event`].

use crate::ws::{WebSocket, WsError};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::time::Duration;

/// How long a single command may take by default.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// A protocol failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CdpError {
    /// The WebSocket or the process behind it failed.
    Transport(String),
    /// Chrome answered with an error object.
    Chrome(i64, String),
    /// No answer arrived in time.
    Timeout(String),
    /// A response did not have the shape the caller expected.
    Shape(String),
}

impl std::fmt::Display for CdpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CdpError::Transport(m) => write!(f, "transport: {m}"),
            CdpError::Chrome(code, m) => write!(f, "chrome error {code}: {m}"),
            CdpError::Timeout(m) => write!(f, "timed out: {m}"),
            CdpError::Shape(m) => write!(f, "unexpected response: {m}"),
        }
    }
}
impl std::error::Error for CdpError {}

impl From<WsError> for CdpError {
    fn from(e: WsError) -> Self {
        match e {
            WsError::Timeout => CdpError::Timeout("no frame arrived".into()),
            other => CdpError::Transport(other.to_string()),
        }
    }
}

/// An event from Chrome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub session: Option<String>,
    pub method: String,
    pub params: Value,
}

/// A live connection to a debugging endpoint.
pub struct Connection {
    ws: WebSocket,
    next_id: u64,
    events: VecDeque<Event>,
    timeout: Duration,
}

impl Connection {
    /// Connect to `ws://host:port/path`.
    pub fn connect(url: &str, timeout: Duration) -> Result<Connection, CdpError> {
        let ws = WebSocket::connect(url, timeout)?;
        Ok(Connection {
            ws,
            next_id: 0,
            events: VecDeque::new(),
            timeout,
        })
    }

    /// Build a connection over an existing socket (for tests and mocks).
    pub fn from_websocket(ws: WebSocket, timeout: Duration) -> Connection {
        Connection {
            ws,
            next_id: 0,
            events: VecDeque::new(),
            timeout,
        }
    }

    /// The timeout used for commands from now on.
    pub fn set_timeout(&mut self, timeout: Duration) -> Result<(), CdpError> {
        self.timeout = timeout;
        self.ws.set_timeout(timeout)?;
        Ok(())
    }

    /// Send one command and wait for its response.
    pub fn call(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<Value, CdpError> {
        self.next_id += 1;
        let id = self.next_id;
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        self.ws.set_timeout(self.timeout)?;
        self.ws.send_text(&msg.to_string())?;
        loop {
            let text = self.ws.recv_text()?;
            let v: Value = serde_json::from_str(&text)
                .map_err(|e| CdpError::Shape(format!("response is not JSON: {e}")))?;
            match v.get("id").and_then(Value::as_u64) {
                Some(response_id) if response_id == id => {
                    if let Some(err) = v.get("error") {
                        let code = err.get("code").and_then(Value::as_i64).unwrap_or(0);
                        let message = err
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown error")
                            .to_owned();
                        return Err(CdpError::Chrome(code, message));
                    }
                    return Ok(v.get("result").cloned().unwrap_or(Value::Null));
                }
                Some(_) => {
                    // A response to a request we no longer wait for; drop it.
                    continue;
                }
                None => {
                    self.events.push_back(Event {
                        session: v
                            .get("sessionId")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        method: v
                            .get("method")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        params: v.get("params").cloned().unwrap_or(Value::Null),
                    });
                }
            }
        }
    }

    /// Send a command on a session.
    pub fn call_session(
        &mut self,
        session: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, CdpError> {
        self.call(method, params, Some(session))
    }

    /// The next queued event, if any.
    pub fn next_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    /// Drop every queued event.
    pub fn drain_events(&mut self) {
        self.events.clear();
    }

    /// Discard queued events and keep only the latest `n`.
    pub fn retain_last_events(&mut self, n: usize) {
        while self.events.len() > n {
            self.events.pop_front();
        }
    }

    /// Wait for an event named `method` (any session) for up to `timeout`.
    pub fn wait_event(&mut self, method: &str, timeout: Duration) -> Result<Event, CdpError> {
        if let Some(i) = self.events.iter().position(|e| e.method == method) {
            return Ok(self.events.remove(i).unwrap_or_else(|| Event {
                session: None,
                method: String::new(),
                params: Value::Null,
            }));
        }
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Err(CdpError::Timeout(format!("no event {method}")));
            }
            self.ws.set_timeout(left)?;
            let text = self.ws.recv_text()?;
            let v: Value = serde_json::from_str(&text)
                .map_err(|e| CdpError::Shape(format!("event is not JSON: {e}")))?;
            let event = Event {
                session: v
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                method: v
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                params: v.get("params").cloned().unwrap_or(Value::Null),
            };
            if event.method == method {
                return Ok(event);
            }
            self.events.push_back(event);
        }
    }
}
