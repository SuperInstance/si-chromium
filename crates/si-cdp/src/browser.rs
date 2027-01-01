//! Driving Chrome: launching it, attaching to a page, reading a page, acting
//! on it.
//!
//! Everything here goes through the DevTools Protocol over the WebSocket
//! client in [`crate::ws`]. The one thing this module does *not* do is build
//! a [`PageSnapshot`](si_page::PageSnapshot): it produces a recording (the
//! raw data in Chrome's own shape, see [`si_page::raw`]) and leaves the
//! redaction and trust rules to `si-page`, where they have one
//! implementation.
//!
//! ```no_run
//! use si_cdp::{Browser, LaunchOptions};
//! use si_page::{ingest, room::{self, RoomBudget}};
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let mut browser = Browser::launch(&LaunchOptions::from_env())?;
//! let mut page = browser.new_page()?;
//! page.navigate("https://example.org/")?;
//! let snapshot = ingest::build(&page.capture()?)?;
//! println!("{}", room::render(&room::build(&snapshot, None, None, &RoomBudget::default())));
//! # Ok(())
//! # }
//! ```

use crate::http::{self, Version};
use crate::rpc::{CdpError, Connection, DEFAULT_TIMEOUT};
use serde_json::{json, Value};
use si_page::raw::RawPage;
use si_page::source::Scroll;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// How to start a browser.
#[derive(Clone, Debug)]
pub struct LaunchOptions {
    /// The browser binary. Defaults to `$SI_CHROME`, then to the first of
    /// `chrome-headless-shell`, `chromium`, `chromium-browser`,
    /// `google-chrome`, `chrome` on `PATH`.
    pub binary: Option<PathBuf>,
    /// Extra command-line arguments, appended after the defaults.
    pub extra_args: Vec<String>,
    /// Where the browser keeps its profile. Defaults to a fresh temporary
    /// directory that is removed when the [`Browser`] is dropped.
    pub user_data_dir: Option<PathBuf>,
    /// How long to wait for the debugging port to appear.
    pub timeout: Duration,
}

impl Default for LaunchOptions {
    fn default() -> LaunchOptions {
        LaunchOptions {
            binary: None,
            extra_args: Vec::new(),
            user_data_dir: None,
            timeout: Duration::from_secs(30),
        }
    }
}

impl LaunchOptions {
    /// Options from the environment: `$SI_CHROME` for the binary,
    /// `$SI_CHROME_ARGS` (space separated) for extra arguments.
    pub fn from_env() -> LaunchOptions {
        let binary = std::env::var_os("SI_CHROME").map(PathBuf::from);
        let extra_args = std::env::var("SI_CHROME_ARGS")
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        LaunchOptions {
            binary,
            extra_args,
            user_data_dir: None,
            timeout: Duration::from_secs(30),
        }
    }
}

/// A browser process with a debugging port, or a connection to one already
/// running.
pub struct Browser {
    conn: Connection,
    child: Option<Child>,
    user_data_dir: Option<PathBuf>,
    /// What `/json/version` reported when the connection was made.
    pub version: Version,
}

fn find_binary(explicit: Option<&Path>) -> Result<PathBuf, CdpError> {
    if let Some(p) = explicit {
        if p.exists() {
            return Ok(p.to_path_buf());
        }
        return Err(CdpError::Transport(format!(
            "{}: browser binary not found (set SI_CHROME)",
            p.display()
        )));
    }
    if let Some(p) = std::env::var_os("SI_CHROME") {
        let p = PathBuf::from(p);
        if p.exists() {
            return Ok(p);
        }
        return Err(CdpError::Transport(format!(
            "{}: $SI_CHROME does not exist",
            p.display()
        )));
    }
    for name in [
        "chrome-headless-shell",
        "chromium",
        "chromium-browser",
        "google-chrome",
        "chrome",
    ] {
        if let Ok(path) = which(name) {
            return Ok(path);
        }
    }
    Err(CdpError::Transport(
        "no browser found: set SI_CHROME to a Chrome or Chromium binary".into(),
    ))
}

fn which(name: &str) -> Result<PathBuf, ()> {
    let path = std::env::var_os("PATH").ok_or(())?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            let ok = std::fs::metadata(&candidate)
                .map(|m| m.is_file())
                .unwrap_or(false);
            if ok {
                return Ok(candidate);
            }
        }
    }
    Err(())
}

impl Browser {
    /// Start a browser and connect to its debugging port.
    pub fn launch(opts: &LaunchOptions) -> Result<Browser, CdpError> {
        let binary = find_binary(opts.binary.as_deref())?;
        let user_data_dir = opts.user_data_dir.clone().unwrap_or_else(|| {
            std::env::temp_dir().join(format!(
                "si-chrome-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ))
        });
        std::fs::create_dir_all(&user_data_dir)
            .map_err(|e| CdpError::Transport(format!("{}: {e}", user_data_dir.display())))?;
        let mut args: Vec<String> = vec![
            "--headless".into(),
            "--remote-debugging-port=0".into(),
            format!("--user-data-dir={}", user_data_dir.display()),
            "--no-first-run".into(),
            "--no-default-browser-check".into(),
        ];
        args.extend(opts.extra_args.iter().cloned());
        args.push("about:blank".into());
        let stderr_path = user_data_dir.join("chrome-stderr.log");
        let stderr_file = std::fs::File::create(&stderr_path)
            .map_err(|e| CdpError::Transport(format!("{}: {e}", stderr_path.display())))?;
        let child = Command::new(&binary)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr_file))
            .spawn()
            .map_err(|e| CdpError::Transport(format!("{}: {e}", binary.display())))?;
        let port_file = user_data_dir.join("DevToolsActivePort");
        let deadline = Instant::now() + opts.timeout;
        let mut child = child;
        loop {
            if let Ok(text) = std::fs::read_to_string(&port_file) {
                let mut lines = text.lines();
                let port = lines.next().and_then(|l| l.trim().parse::<u16>().ok());
                let path = lines.next().map(str::to_owned);
                if let (Some(port), Some(path)) = (port, path) {
                    let url = format!("ws://127.0.0.1:{port}{path}");
                    let conn = Connection::connect(&url, DEFAULT_TIMEOUT)?;
                    let version = http::version("127.0.0.1", port, DEFAULT_TIMEOUT)
                        .map_err(|e| CdpError::Transport(e.to_string()))?;
                    return Ok(Browser {
                        conn,
                        child: Some(child),
                        user_data_dir: Some(user_data_dir),
                        version,
                    });
                }
            }
            if let Some(status) = child
                .try_wait()
                .map_err(|e| CdpError::Transport(e.to_string()))?
            {
                return Err(CdpError::Transport(format!(
                    "{} exited before opening its debugging port ({status}){}",
                    binary.display(),
                    stderr_tail(&stderr_path)
                )));
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(CdpError::Transport(format!(
                    "{} did not open a debugging port in time{}",
                    binary.display(),
                    stderr_tail(&stderr_path)
                )));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Connect to a running browser's WebSocket URL
    /// (`ws://127.0.0.1:port/devtools/browser/<id>`).
    pub fn connect(ws_url: &str) -> Result<Browser, CdpError> {
        let (_, port, _) = crate::ws::parse_ws_url(ws_url)?;
        let conn = Connection::connect(ws_url, DEFAULT_TIMEOUT)?;
        let version = http::version("127.0.0.1", port, DEFAULT_TIMEOUT)
            .map_err(|e| CdpError::Transport(e.to_string()))?;
        Ok(Browser {
            conn,
            child: None,
            user_data_dir: None,
            version,
        })
    }

    /// The browser-level connection.
    pub fn connection(&mut self) -> &mut Connection {
        &mut self.conn
    }

    /// Open a new page in its own connection.
    pub fn new_page(&mut self) -> Result<Page, CdpError> {
        let target_id = self
            .conn
            .call("Target.createTarget", json!({ "url": "about:blank" }), None)?
            .get("targetId")
            .and_then(Value::as_str)
            .ok_or_else(|| CdpError::Shape("Target.createTarget without targetId".into()))?
            .to_owned();
        let url = self.version.web_socket_debugger_url.clone();
        let conn = Connection::connect(&url, DEFAULT_TIMEOUT)?;
        Page::attach(conn, target_id)
    }

    /// Close a page by target id.
    pub fn close_target(&mut self, target_id: &str) -> Result<(), CdpError> {
        self.conn
            .call("Target.closeTarget", json!({ "targetId": target_id }), None)?;
        Ok(())
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(dir) = &self.user_data_dir {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// One page (a target), attached over its own connection.
pub struct Page {
    /// The connection; every command is sent with [`Page::session`].
    pub conn: Connection,
    pub target_id: String,
    pub session: String,
    /// How long [`Page::settle`] waits for a page to finish loading.
    pub settle_timeout: Duration,
}

const INTERESTING_TAGS: &[&str] = &[
    "A", "AREA", "INPUT", "TEXTAREA", "SELECT", "BUTTON", "FORM", "IFRAME", "FRAME",
];

/// One `<iframe>` or `<frame>` host, in document order.
#[derive(Clone, Debug, PartialEq, Eq)]
struct IFrameHost {
    src: String,
    sandboxed: bool,
}

/// Last lines of the browser's stderr, for a launch failure.
fn stderr_tail(path: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(path) else {
        return String::new();
    };
    let tail: String = text
        .lines()
        .rev()
        .take(8)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join(" | ");
    if tail.is_empty() {
        String::new()
    } else {
        format!(": {tail}")
    }
}

/// Sandbox flag for each frame. Frame 0 is the main document. Each later
/// frame takes the first unused iframe whose resolved `src` matches its URL.
/// A missing sandboxed frame does not lend its flag to the next frame.
fn sandbox_flags_for_frames(
    page_url: &str,
    frame_urls: &[String],
    iframes: &[IFrameHost],
) -> Vec<bool> {
    let mut used = vec![false; iframes.len()];
    let mut flags = Vec::with_capacity(frame_urls.len());
    for (i, frame_url) in frame_urls.iter().enumerate() {
        if i == 0 {
            flags.push(false);
            continue;
        }
        let mut matched = false;
        for (j, host) in iframes.iter().enumerate() {
            if used[j] {
                continue;
            }
            let resolved = if host.src.is_empty() {
                String::new()
            } else {
                si_page::url::resolve(page_url, &host.src)
            };
            if urls_match(frame_url, &resolved) || urls_match(frame_url, &host.src) {
                used[j] = true;
                flags.push(host.sandboxed);
                matched = true;
                break;
            }
        }
        if !matched {
            flags.push(false);
        }
    }
    flags
}

fn urls_match(frame_url: &str, host_url: &str) -> bool {
    if frame_url.is_empty() || host_url.is_empty() {
        return false;
    }
    frame_url == host_url || frame_url.trim_end_matches('/') == host_url.trim_end_matches('/')
}

impl Page {
    /// Wrap an attachment created elsewhere (a mock browser, a test).
    pub fn attach(mut conn: Connection, target_id: String) -> Result<Page, CdpError> {
        let session = conn
            .call(
                "Target.attachToTarget",
                json!({ "targetId": target_id, "flatten": true }),
                None,
            )?
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| CdpError::Shape("Target.attachToTarget without sessionId".into()))?
            .to_owned();
        Ok(Page {
            conn,
            target_id,
            session,
            settle_timeout: Duration::from_secs(15),
        })
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, CdpError> {
        self.conn.call(method, params, Some(&self.session))
    }

    /// Enable the domains a session needs.
    pub fn enable(&mut self) -> Result<(), CdpError> {
        self.call("Page.enable", json!({}))?;
        self.call("DOM.enable", json!({}))?;
        self.call("Accessibility.enable", json!({}))?;
        self.conn.drain_events();
        Ok(())
    }

    /// Evaluate JavaScript and return the result by value. A thrown
    /// exception is an error.
    pub fn evaluate(&mut self, expression: &str) -> Result<Value, CdpError> {
        let r = self.call(
            "Runtime.evaluate",
            json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }),
        )?;
        if let Some(exc) = r.get("exceptionDetails") {
            let text = exc
                .get("exception")
                .and_then(|e| e.get("description"))
                .and_then(Value::as_str)
                .or_else(|| exc.get("text").and_then(Value::as_str))
                .unwrap_or("exception");
            return Err(CdpError::Shape(text.chars().take(300).collect()));
        }
        Ok(r.get("result")
            .and_then(|res| res.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    /// Evaluate JavaScript that returns a string.
    pub fn evaluate_string(&mut self, expression: &str) -> Result<String, CdpError> {
        match self.evaluate(expression)? {
            Value::String(s) => Ok(s),
            _ => Ok(String::new()),
        }
    }

    /// The document's URL.
    pub fn url(&mut self) -> Result<String, CdpError> {
        self.evaluate_string("location.href")
    }

    /// The document's title.
    pub fn title(&mut self) -> Result<String, CdpError> {
        self.evaluate_string("document.title")
    }

    /// Go to `url` and wait for the page to settle.
    pub fn navigate(&mut self, url: &str) -> Result<(), CdpError> {
        let r = self.call("Page.navigate", json!({ "url": url }))?;
        if let Some(err) = r.get("errorText").and_then(Value::as_str) {
            return Err(CdpError::Transport(format!(
                "navigation to {url} failed: {err}"
            )));
        }
        self.settle()
    }

    /// Wait until the document is complete and its URL has stopped
    /// changing. Pages that navigate again right after loading (redirects,
    /// scripts) settle on the final document.
    pub fn settle(&mut self) -> Result<(), CdpError> {
        let deadline = Instant::now() + self.settle_timeout;
        let mut last = String::new();
        let mut stable = 0u32;
        loop {
            if let (Ok(state), Ok(url)) = (self.evaluate_string("document.readyState"), self.url())
            {
                if state == "complete" && url == last {
                    stable += 1;
                    if stable >= 2 {
                        return Ok(());
                    }
                } else {
                    stable = 0;
                }
                last = url;
            }
            if Instant::now() > deadline {
                return Err(CdpError::Timeout(format!(
                    "page did not settle within {} ms",
                    self.settle_timeout.as_millis()
                )));
            }
            std::thread::sleep(Duration::from_millis(80));
        }
    }

    fn frame_list(&mut self) -> Result<Vec<Value>, CdpError> {
        let tree = self.call("Page.getFrameTree", json!({}))?;
        let mut out = Vec::new();
        fn walk(node: &Value, out: &mut Vec<Value>) {
            if let Some(frame) = node.get("frame") {
                out.push(frame.clone());
            }
            if let Some(children) = node.get("childFrames").and_then(Value::as_array) {
                for c in children {
                    walk(c, out);
                }
            }
        }
        walk(tree.get("frameTree").unwrap_or(&Value::Null), &mut out);
        Ok(out)
    }

    /// The DOM nodes the page model needs, and the iframe hosts in document
    /// order. A child frame is matched to a host by URL, because a browser
    /// can omit a sandboxed frame from `Page.getFrameTree`.
    fn dom_nodes(&mut self) -> Result<(Vec<Value>, Vec<IFrameHost>), CdpError> {
        let root = self.call("DOM.getDocument", json!({ "depth": -1, "pierce": true }))?;
        let root = root.get("root").cloned().unwrap_or(Value::Null);
        let mut out = Vec::new();
        let mut iframes = Vec::new();
        fn attrs_of(node: &Value) -> Vec<String> {
            node.get("attributes")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default()
        }
        fn walk(node: &Value, out: &mut Vec<Value>, iframes: &mut Vec<IFrameHost>, depth: usize) {
            if depth > 400 {
                return;
            }
            let name = node
                .get("nodeName")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let attrs = attrs_of(node);
            let get = |k: &str| -> Option<String> {
                attrs
                    .chunks(2)
                    .find(|c| c.len() == 2 && c[0].eq_ignore_ascii_case(k))
                    .map(|c| c[1].clone())
            };
            let interesting = INTERESTING_TAGS.contains(&name)
                || get("contenteditable").is_some()
                || get("role").is_some()
                || get("data-testid").is_some();
            if interesting {
                if let Some(backend) = node.get("backendNodeId").and_then(Value::as_u64) {
                    out.push(
                        json!({ "backendNodeId": backend, "nodeName": name, "attributes": attrs }),
                    );
                }
            }
            if name == "IFRAME" || name == "FRAME" {
                let src = get("src").unwrap_or_else(|| {
                    if get("srcdoc").is_some() {
                        "about:srcdoc".into()
                    } else {
                        String::new()
                    }
                });
                iframes.push(IFrameHost {
                    src,
                    sandboxed: get("sandbox").is_some(),
                });
            }
            if let Some(children) = node.get("children").and_then(Value::as_array) {
                for c in children {
                    walk(c, out, iframes, depth + 1);
                }
            }
            if let Some(roots) = node.get("shadowRoots").and_then(Value::as_array) {
                for r in roots {
                    if let Some(children) = r.get("children").and_then(Value::as_array) {
                        for c in children {
                            walk(c, out, iframes, depth + 1);
                        }
                    }
                }
            }
            if let Some(doc) = node.get("contentDocument") {
                walk(doc, out, iframes, depth + 1);
            }
        }
        walk(&root, &mut out, &mut iframes, 0);
        Ok((out, iframes))
    }

    /// Record the page: frames, every frame's accessibility tree, and the
    /// DOM facts, in the format [`RawPage::from_json`] reads.
    pub fn recording(&mut self) -> Result<Value, CdpError> {
        let frames = self.frame_list()?;
        let (dom, iframes) = self.dom_nodes()?;
        let title = self.title().unwrap_or_default();
        let url = self.url().unwrap_or_default();
        let frame_urls: Vec<String> = frames
            .iter()
            .map(|f| {
                f.get("url")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect();
        let sandboxed = sandbox_flags_for_frames(&url, &frame_urls, &iframes);
        let mut frame_values = Vec::new();
        let mut ax = Vec::new();
        for (frames_done, f) in frames.iter().enumerate() {
            let id = f
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let u = frame_urls.get(frames_done).cloned().unwrap_or_default();
            frame_values.push(json!({
                "id": id,
                "parentId": f.get("parentId"),
                "origin": f.get("securityOrigin"),
                "url": u,
                "sandboxed": sandboxed.get(frames_done).copied().unwrap_or(false),
            }));
            let nodes = self.call("Accessibility.getFullAXTree", json!({ "frameId": id }))?;
            ax.push(json!({ "frameId": id, "nodes": nodes.get("nodes").cloned().unwrap_or(Value::Array(Vec::new())) }));
        }
        Ok(json!({ "title": title, "url": url, "frames": frame_values, "ax": ax, "dom": dom }))
    }

    /// Capture the page as raw data, ready for `si_page::ingest`.
    pub fn capture(&mut self) -> Result<RawPage, CdpError> {
        let v = self.recording()?;
        RawPage::from_json(&v).map_err(|e| CdpError::Shape(e.to_string()))
    }

    /// Click the element with backend id `backend`, at the centre of its
    /// first layout quad.
    pub fn click(&mut self, backend: u32) -> Result<(), CdpError> {
        self.call(
            "DOM.scrollIntoViewIfNeeded",
            json!({ "backendNodeId": backend }),
        )?;
        let quads = self
            .call("DOM.getContentQuads", json!({ "backendNodeId": backend }))?
            .get("quads")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| CdpError::Shape("DOM.getContentQuads without quads".into()))?;
        let quad = quads
            .iter()
            .find_map(|q| q.as_array())
            .filter(|q| q.len() == 8)
            .ok_or_else(|| CdpError::Shape("element has no layout box to click".into()))?;
        let nums: Vec<f64> = quad.iter().filter_map(Value::as_f64).collect();
        let x = (nums[0] + nums[2] + nums[4] + nums[6]) / 4.0;
        let y = (nums[1] + nums[3] + nums[5] + nums[7]) / 4.0;
        self.call(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseMoved", "x": x, "y": y }),
        )?;
        self.call("Input.dispatchMouseEvent", json!({ "type": "mousePressed", "x": x, "y": y, "button": "left", "buttons": 1, "clickCount": 1 }))?;
        self.call("Input.dispatchMouseEvent", json!({ "type": "mouseReleased", "x": x, "y": y, "button": "left", "buttons": 0, "clickCount": 1 }))?;
        Ok(())
    }

    /// Replace the content of the editable element with backend id
    /// `backend` by `text`.
    pub fn fill(&mut self, backend: u32, text: &str) -> Result<(), CdpError> {
        self.call("DOM.focus", json!({ "backendNodeId": backend }))?;
        for kind in ["keyDown", "keyUp"] {
            self.call(
                "Input.dispatchKeyEvent",
                json!({ "type": kind, "key": "a", "code": "KeyA", "modifiers": 2, "windowsVirtualKeyCode": 65 }),
            )?;
        }
        self.call("Input.insertText", json!({ "text": text }))?;
        Ok(())
    }

    /// Choose the option of a `<select>` whose text equals `option`
    /// (ignoring case and surrounding space). `false` when none matches.
    pub fn select(&mut self, backend: u32, option: &str) -> Result<bool, CdpError> {
        let object = self
            .call("DOM.resolveNode", json!({ "backendNodeId": backend }))?
            .get("object")
            .and_then(|o| o.get("objectId"))
            .and_then(Value::as_str)
            .ok_or_else(|| CdpError::Shape("DOM.resolveNode without objectId".into()))?
            .to_owned();
        let r = self.call(
            "Runtime.callFunctionOn",
            json!({
                "objectId": object,
                "functionDeclaration": "function(t){ t = t.trim().toLowerCase(); const o = Array.from(this.options).find(o => o.text.trim().toLowerCase() === t); if (!o) return false; this.selectedIndex = o.index; this.dispatchEvent(new Event('input', {bubbles: true})); this.dispatchEvent(new Event('change', {bubbles: true})); return true; }",
                "arguments": [ { "value": option } ],
                "returnByValue": true
            }),
        )?;
        Ok(r.get("result")
            .and_then(|res| res.get("value"))
            .and_then(Value::as_bool)
            .unwrap_or(false))
    }

    /// Press one key.
    pub fn press(&mut self, key: &str) -> Result<(), CdpError> {
        let (code, vk, text) = key_descriptors(key);
        for kind in ["keyDown", "keyUp"] {
            let mut event = json!({ "type": kind, "key": key, "code": code, "windowsVirtualKeyCode": vk, "nativeVirtualKeyCode": vk });
            if !text.is_empty() {
                event["text"] = json!(text);
                event["unmodifiedText"] = json!(text);
            }
            self.call("Input.dispatchKeyEvent", event)?;
        }
        Ok(())
    }

    /// Scroll the page.
    pub fn scroll(&mut self, direction: Scroll, amount: u32) -> Result<(), CdpError> {
        let amount = amount.clamp(1, 10_000) as f64;
        let (dx, dy) = match direction {
            Scroll::Up => (0.0, -amount),
            Scroll::Down => (0.0, amount),
            Scroll::Left => (-amount, 0.0),
            Scroll::Right => (amount, 0.0),
        };
        self.call(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseWheel", "x": 0, "y": 0, "deltaX": dx, "deltaY": dy }),
        )?;
        Ok(())
    }

    fn history_step(&mut self, delta: i64) -> Result<(), CdpError> {
        let h = self.call("Page.getNavigationHistory", json!({}))?;
        let index = h.get("currentIndex").and_then(Value::as_i64).unwrap_or(0);
        let entries = h
            .get("entries")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let target = index + delta;
        if target < 0 || target >= entries.len() as i64 {
            return Err(CdpError::Transport(
                if delta < 0 {
                    "no page to go back to"
                } else {
                    "no page to go forward to"
                }
                .into(),
            ));
        }
        let id = entries[target as usize]
            .get("id")
            .cloned()
            .unwrap_or(Value::Null);
        self.call("Page.navigateToHistoryEntry", json!({ "entryId": id }))?;
        self.settle()
    }

    /// Go back in history.
    pub fn back(&mut self) -> Result<(), CdpError> {
        self.history_step(-1)
    }

    /// Go forward in history.
    pub fn forward(&mut self) -> Result<(), CdpError> {
        self.history_step(1)
    }

    /// Reload the page.
    pub fn reload(&mut self) -> Result<(), CdpError> {
        self.call("Page.reload", json!({}))?;
        self.settle()
    }

    /// The visible text of the element with backend id `backend`.
    pub fn text_of(&mut self, backend: u32, max_chars: usize) -> Result<String, CdpError> {
        let object = self
            .call("DOM.resolveNode", json!({ "backendNodeId": backend }))?
            .get("object")
            .and_then(|o| o.get("objectId"))
            .and_then(Value::as_str)
            .ok_or_else(|| CdpError::Shape("DOM.resolveNode without objectId".into()))?
            .to_owned();
        let r = self.call(
            "Runtime.callFunctionOn",
            json!({
                "objectId": object,
                "functionDeclaration": "function(n){ return String(this.innerText || this.textContent || '').slice(0, n); }",
                "arguments": [ { "value": max_chars } ],
                "returnByValue": true
            }),
        )?;
        Ok(r.get("result")
            .and_then(|res| res.get("value"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned())
    }

    /// A PNG screenshot of the viewport.
    pub fn screenshot(&mut self) -> Result<Vec<u8>, CdpError> {
        let r = self.call("Page.captureScreenshot", json!({ "format": "png" }))?;
        let data = r.get("data").and_then(Value::as_str).unwrap_or_default();
        Ok(base64_decode(data))
    }

    /// Close the page.
    pub fn close(mut self) -> Result<(), CdpError> {
        self.conn.call(
            "Target.closeTarget",
            json!({ "targetId": self.target_id }),
            None,
        )?;
        Ok(())
    }
}

fn key_descriptors(key: &str) -> (String, u32, String) {
    match key {
        "Enter" => ("Enter".into(), 13, "\r".into()),
        "Escape" => ("Escape".into(), 27, String::new()),
        "Tab" => ("Tab".into(), 9, String::new()),
        "ArrowDown" => ("ArrowDown".into(), 40, String::new()),
        "ArrowUp" => ("ArrowUp".into(), 38, String::new()),
        "ArrowLeft" => ("ArrowLeft".into(), 37, String::new()),
        "ArrowRight" => ("ArrowRight".into(), 39, String::new()),
        "Backspace" => ("Backspace".into(), 8, String::new()),
        "Delete" => ("Delete".into(), 46, String::new()),
        "Space" => ("Space".into(), 32, " ".into()),
        "Home" => ("Home".into(), 36, String::new()),
        "End" => ("End".into(), 35, String::new()),
        "PageUp" => ("PageUp".into(), 33, String::new()),
        "PageDown" => ("PageDown".into(), 34, String::new()),
        "Shift+Tab" => ("Tab".into(), 9, String::new()),
        other => {
            let mut chars = other.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => {
                    let upper = c.to_ascii_uppercase();
                    if c.is_ascii_alphabetic() {
                        (format!("Key{upper}"), upper as u32, other.to_owned())
                    } else if c.is_ascii_digit() {
                        (format!("Digit{c}"), c as u32, other.to_owned())
                    } else {
                        (String::new(), c as u32, other.to_owned())
                    }
                }
                _ => (String::new(), 0, String::new()),
            }
        }
    }
}

/// Read the `DevToolsActivePort` file of a running Chrome profile and
/// return its WebSocket URL.
pub fn devtools_url(profile_dir: &Path) -> Result<String, CdpError> {
    let text = std::fs::read_to_string(profile_dir.join("DevToolsActivePort"))
        .map_err(|e| CdpError::Transport(format!("DevToolsActivePort: {e}")))?;
    let mut lines = text.lines();
    let port = lines
        .next()
        .and_then(|l| l.trim().parse::<u16>().ok())
        .ok_or_else(|| CdpError::Transport("DevToolsActivePort has no port".into()))?;
    let path = lines
        .next()
        .unwrap_or("/devtools/browser")
        .trim()
        .to_owned();
    Ok(format!("ws://127.0.0.1:{port}{path}"))
}

/// Decode base64 (standard alphabet, padding optional).
pub(crate) fn base64_decode(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u32;
    for b in s.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        } as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(src: &str, sandboxed: bool) -> IFrameHost {
        IFrameHost {
            src: src.into(),
            sandboxed,
        }
    }

    #[test]
    fn sandbox_flags_follow_url_when_a_sandboxed_frame_is_missing() {
        let page = "file:///tmp/frames.html";
        let frames = vec![
            page.to_string(),
            "file:///tmp/child.html".into(),
            "data:text/html,<p>opaque</p>".into(),
        ];
        let iframes = vec![
            host("child.html", false),
            host("child.html", true),
            host("data:text/html,<p>opaque</p>", false),
        ];
        assert_eq!(
            sandbox_flags_for_frames(page, &frames, &iframes),
            vec![false, false, false]
        );
    }

    #[test]
    fn sandbox_flags_keep_two_frames_with_the_same_src_in_order() {
        let page = "file:///tmp/frames.html";
        let frames = vec![
            page.to_string(),
            "file:///tmp/child.html".into(),
            "file:///tmp/child.html".into(),
            "data:text/html,<p>opaque</p>".into(),
        ];
        let iframes = vec![
            host("child.html", false),
            host("child.html", true),
            host("data:text/html,<p>opaque</p>", false),
        ];
        assert_eq!(
            sandbox_flags_for_frames(page, &frames, &iframes),
            vec![false, false, true, false]
        );
    }
}
