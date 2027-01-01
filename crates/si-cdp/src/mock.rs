//! A mock browser for tests: a real TCP listener that speaks the DevTools
//! Protocol just well enough to serve recorded pages.
//!
//! It exists so that the protocol client ([`crate::rpc`], [`crate::ws`])
//! can be tested on machines without Chrome, and so that the same
//! recording produces the same snapshot whether it is read from disk or
//! fetched "over the wire". It answers exactly the commands the client
//! uses and rejects anything else with `-32601`, so a test that needs a
//! command the mock lacks fails loudly instead of silently passing.
//!
//! ```no_run
//! use si_cdp::{Browser, mock::MockBrowser};
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let recording: serde_json::Value = serde_json::from_str(include_str!("../../../fixtures/raw/signin.json"))?;
//! let mock = MockBrowser::start_one(recording)?;
//! let mut browser = Browser::connect(&mock.url)?;
//! let mut page = browser.new_page()?;
//! page.navigate("file:///tmp/signin.html")?;
//! assert!(mock.calls().iter().any(|(m, _)| m == "Accessibility.getFullAXTree"));
//! # Ok(())
//! # }
//! ```

use crate::ws::{base64, sha1};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

#[derive(Clone, Debug)]
struct MockPage {
    target_id: String,
    session: String,
    url: String,
    title: String,
    recording: Option<Value>,
    /// Where in `[about:blank, current]` history the page is.
    history_index: i64,
}

#[derive(Default)]
struct State {
    pages: Vec<MockPage>,
    /// `(method, params)` in arrival order, across all sessions.
    calls: Vec<(String, Value)>,
    next_id: u64,
    /// Recordings by document URL; a navigation to that URL serves it.
    recordings: BTreeMap<String, Value>,
}

/// A mock browser listening on loopback.
pub struct MockBrowser {
    /// The browser-level WebSocket URL.
    pub url: String,
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

fn frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = vec![0x80 | opcode];
    let n = payload.len();
    if n < 126 {
        f.push(n as u8);
    } else if n <= u16::MAX as usize {
        f.push(126);
        f.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        f.push(127);
        f.extend_from_slice(&(n as u64).to_be_bytes());
    }
    f.extend_from_slice(payload);
    f
}

/// Read one frame; client frames are masked, the mock's are not.
fn read_frame(stream: &mut TcpStream) -> std::io::Result<Option<(u8, Vec<u8>)>> {
    let mut head = [0u8; 2];
    match stream.read_exact(&mut head) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let opcode = head[0] & 0x0F;
    let masked = head[1] & 0x80 != 0;
    let mut len = u64::from(head[1] & 0x7F);
    if len == 126 {
        let mut b = [0u8; 2];
        stream.read_exact(&mut b)?;
        len = u64::from(u16::from_be_bytes(b));
    } else if len == 127 {
        let mut b = [0u8; 8];
        stream.read_exact(&mut b)?;
        len = u64::from_be_bytes(b);
    }
    let mut mask = [0u8; 4];
    if masked {
        stream.read_exact(&mut mask)?;
    }
    let mut payload = vec![0u8; len as usize];
    stream.read_exact(&mut payload)?;
    if masked {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
    }
    Ok(Some((opcode, payload)))
}

/// Read the request head (up to the blank line) and return it as text.
fn read_head(stream: &mut TcpStream) -> Option<String> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match stream.read_exact(&mut byte) {
            Ok(()) => {}
            Err(_) => return None,
        }
        head.push(byte[0]);
        if head.ends_with(b"\r\n\r\n") {
            return Some(String::from_utf8_lossy(&head).to_string());
        }
        if head.len() > 16 * 1024 {
            return None;
        }
    }
}

fn serve(mut stream: TcpStream, state: Arc<Mutex<State>>) {
    stream.set_read_timeout(Some(Duration::from_secs(120))).ok();
    let Some(head) = read_head(&mut stream) else {
        return;
    };
    let request_line = head.lines().next().unwrap_or_default().to_owned();
    if request_line.contains("/json/") {
        let port = stream.local_addr().map(|a| a.port()).unwrap_or(0);
        let body = if request_line.contains("/json/version") {
            json!({ "Browser": "MockChrome/0", "Protocol-Version": "1.3", "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/browser/mock"), "User-Agent": "MockChrome/0" })
        } else {
            json!([])
        };
        let text = body.to_string();
        let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", text.len(), text).as_bytes());
        return;
    }
    let key = head
        .lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("sec-websocket-key"))
        .map(|(_, v)| v.trim().to_owned())
        .unwrap_or_default();
    let mut input = key.into_bytes();
    input.extend_from_slice(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    let response = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
        base64(&sha1(&input))
    );
    if stream.write_all(response.as_bytes()).is_err() {
        return;
    }
    loop {
        let (opcode, payload) = match read_frame(&mut stream) {
            Ok(Some(f)) => f,
            _ => return,
        };
        match opcode {
            0x8 => {
                let _ = stream.write_all(&frame(0x8, &payload));
                return;
            }
            0x9 => {
                if stream.write_all(&frame(0xA, &payload)).is_err() {
                    return;
                }
            }
            0x1 => {
                let text = String::from_utf8_lossy(&payload).to_string();
                let reply = handle(&text, &state);
                if stream.write_all(&frame(0x1, reply.as_bytes())).is_err() {
                    return;
                }
            }
            _ => {}
        }
    }
}

fn recording_of(page: &MockPage) -> Value {
    page.recording.clone().unwrap_or_else(
        || json!({ "title": page.title, "url": page.url, "frames": [], "ax": [], "dom": [] }),
    )
}

fn handle(text: &str, state: &Arc<Mutex<State>>) -> String {
    let msg: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => return json!({ "id": Value::Null, "error": { "code": -32700, "message": e.to_string() } }).to_string(),
    };
    let id = msg.get("id").cloned().unwrap_or(Value::Null);
    let method = msg
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let params = msg.get("params").cloned().unwrap_or(json!({}));
    let session = msg
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    st.calls.push((method.clone(), params.clone()));
    let outcome = match dispatch(&mut st, &method, &params, session.as_deref()) {
        Ok(v) => json!({ "id": id, "result": v }),
        Err((code, message)) => json!({ "id": id, "error": { "code": code, "message": message } }),
    };
    outcome.to_string()
}

type RpcResult = Result<Value, (i64, String)>;

fn dispatch(st: &mut State, method: &str, params: &Value, session: Option<&str>) -> RpcResult {
    match method {
        "Target.createTarget" => {
            st.next_id += 1;
            let target_id = format!("t{}", st.next_id);
            st.pages.push(MockPage {
                target_id: target_id.clone(),
                session: String::new(),
                url: "about:blank".into(),
                title: String::new(),
                recording: None,
                history_index: 0,
            });
            Ok(json!({ "targetId": target_id }))
        }
        "Target.attachToTarget" => {
            let target_id = params
                .get("targetId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            st.next_id += 1;
            let session_id = format!("s{}", st.next_id);
            let page = st
                .pages
                .iter_mut()
                .find(|p| p.target_id == target_id)
                .ok_or((-32602, format!("unknown target {target_id}")))?;
            page.session = session_id.clone();
            Ok(json!({ "sessionId": session_id }))
        }
        "Target.closeTarget" => Ok(json!({ "success": true })),
        _ if session.is_none() => {
            Err((-32601, format!("mock browser does not implement {method}")))
        }
        _ => {
            let index = st
                .pages
                .iter()
                .position(|p| p.session == session.unwrap_or_default())
                .ok_or((-32602, "unknown session".to_owned()))?;
            let recordings = &st.recordings;
            let page = &mut st.pages[index];
            page_command(page, recordings, method, params)
        }
    }
}

fn page_command(
    page: &mut MockPage,
    recordings: &BTreeMap<String, Value>,
    method: &str,
    params: &Value,
) -> RpcResult {
    match method {
        "Page.enable"
        | "DOM.enable"
        | "Accessibility.enable"
        | "Runtime.enable"
        | "Network.enable" => Ok(json!({})),
        "Page.navigate" => {
            page.url = params
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            page.history_index = 1;
            if let Some(rec) = recordings.get(&page.url).cloned() {
                page.title = rec
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                page.recording = Some(rec);
            }
            Ok(json!({ "frameId": "f0" }))
        }
        "Page.getFrameTree" => {
            let rec = recording_of(page);
            let mut frames: Vec<Value> = rec
                .get("frames")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if frames.is_empty() {
                frames.push(
                    json!({ "id": "f0", "url": page.url, "securityOrigin": "", "origin": "" }),
                );
            }
            // recordings store the origin as `origin`; the protocol calls it `securityOrigin`
            let as_protocol = |f: &Value| {
                let mut p = f.clone();
                p["securityOrigin"] = f.get("origin").cloned().unwrap_or(Value::Null);
                p
            };
            let mut root = as_protocol(&frames[0]);
            root["url"] = json!(page.url);
            let children: Vec<Value> = frames
                .iter()
                .skip(1)
                .map(|f| json!({ "frame": as_protocol(f), "childFrames": [] }))
                .collect();
            Ok(json!({ "frameTree": { "frame": root, "childFrames": children } }))
        }
        "Runtime.evaluate" => {
            let expr = params
                .get("expression")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let value = if expr.contains("readyState") {
                json!("complete")
            } else if expr.contains("document.title") {
                json!(page.title)
            } else if expr.contains("location.href") {
                json!(page.url)
            } else {
                Value::Null
            };
            Ok(json!({ "result": { "type": "string", "value": value } }))
        }
        "Runtime.callFunctionOn" => Ok(json!({ "result": { "type": "boolean", "value": true } })),
        "Accessibility.getFullAXTree" => {
            let rec = recording_of(page);
            let frame_id = params
                .get("frameId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let nodes = rec
                .get("ax")
                .and_then(Value::as_array)
                .and_then(|trees| {
                    trees
                        .iter()
                        .find(|t| t.get("frameId").and_then(Value::as_str) == Some(frame_id))
                        .or_else(|| trees.first())
                })
                .and_then(|t| t.get("nodes").cloned())
                .unwrap_or_else(|| json!([]));
            Ok(json!({ "nodes": nodes }))
        }
        "DOM.getDocument" => {
            let rec = recording_of(page);
            let children: Vec<Value> = rec
                .get("dom")
                .and_then(Value::as_array)
                .map(|d| {
                    d.iter()
                        .map(|n| json!({ "nodeName": n.get("nodeName"), "attributes": n.get("attributes"), "backendNodeId": n.get("backendNodeId") }))
                        .collect()
                })
                .unwrap_or_default();
            Ok(
                json!({ "root": { "nodeName": "#document", "documentURL": page.url, "backendNodeId": 1, "children": children, "shadowRoots": [], "attributes": [] } }),
            )
        }
        "DOM.scrollIntoViewIfNeeded" | "DOM.focus" => Ok(json!({})),
        "DOM.getContentQuads" => {
            Ok(json!({ "quads": [[10.0, 10.0, 110.0, 10.0, 110.0, 40.0, 10.0, 40.0]] }))
        }
        "DOM.resolveNode" => Ok(json!({ "object": { "objectId": "o1" } })),
        "Page.getNavigationHistory" => Ok(
            json!({ "currentIndex": page.history_index, "entries": [ { "id": 0, "url": "about:blank" }, { "id": 1, "url": page.url } ] }),
        ),
        "Page.navigateToHistoryEntry" => {
            let entry = params.get("entryId").and_then(Value::as_i64).unwrap_or(1);
            if !(0..=1).contains(&entry) {
                return Err((-32000, "no such history entry".to_owned()));
            }
            page.history_index = entry;
            if entry == 0 {
                page.url = "about:blank".into();
            }
            Ok(json!({}))
        }
        "Page.captureScreenshot" => Ok(json!({ "data": "" })),
        m if m.starts_with("Input.") || m == "Page.reload" => Ok(json!({})),
        other => Err((-32601, format!("mock browser does not implement {other}"))),
    }
}

impl MockBrowser {
    /// Start a mock browser that can serve the given recordings. A
    /// navigation to a URL serves the recording whose `url` equals it; any
    /// other URL keeps the current recording (or none).
    pub fn start(recordings: Vec<Value>) -> std::io::Result<MockBrowser> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        let recordings: BTreeMap<String, Value> = recordings
            .into_iter()
            .map(|r| {
                (
                    r.get("url")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    r,
                )
            })
            .collect();
        let state = Arc::new(Mutex::new(State {
            recordings,
            ..State::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (state2, stop2) = (Arc::clone(&state), Arc::clone(&stop));
        let handle = std::thread::spawn(move || {
            listener.set_nonblocking(true).ok();
            loop {
                if stop2.load(Ordering::SeqCst) {
                    return;
                }
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let state = Arc::clone(&state2);
                        std::thread::spawn(move || serve(stream, state));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20))
                    }
                    Err(_) => return,
                }
            }
        });
        Ok(MockBrowser {
            url: format!("ws://127.0.0.1:{port}/devtools/browser/mock"),
            state,
            stop,
            handle: Some(handle),
        })
    }

    /// Start a mock browser with one recording.
    pub fn start_one(recording: Value) -> std::io::Result<MockBrowser> {
        MockBrowser::start(vec![recording])
    }

    /// Every command the mock received, in order.
    pub fn calls(&self) -> Vec<(String, Value)> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .calls
            .clone()
    }

    /// The current URL of each page, in creation order.
    pub fn page_urls(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pages
            .iter()
            .map(|p| p.url.clone())
            .collect()
    }
}

impl Drop for MockBrowser {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}
