//! Raw browser data in the shape Chrome reports it, and the JSON form it is
//! recorded in.
//!
//! A transport fills in a [`RawPage`] and hands it to
//! [`ingest::build`](crate::ingest::build); it never builds a
//! [`PageSnapshot`](crate::model::PageSnapshot) itself, so the redaction and
//! trust rules have exactly one implementation.
//!
//! # Recording format
//!
//! ```json
//! {
//!   "title": "Sign in",
//!   "url": "https://example.org/login",
//!   "frames": [{"id": "A", "parentId": null, "origin": "https://example.org", "url": "https://example.org/login"}],
//!   "ax": [{"frameId": "A", "nodes": [ { "nodeId": "1", "ignored": false, "role": {"type": "role", "value": "link"},
//!             "name": {"type": "computedString", "value": "Docs"}, "properties": [{"name": "url", "value": {"type": "url", "value": "https://example.org/docs"}}],
//!             "childIds": ["2"], "backendDOMNodeId": 7 } ]}],
//!   "dom": [{"backendNodeId": 7, "nodeName": "A", "attributes": ["href", "/docs"]}]
//! }
//! ```
//!
//! `frames` is `Page.getFrameTree` flattened; `ax` holds one
//! `Accessibility.getFullAXTree` result per frame; `dom` holds the DOM nodes
//! a transport chose to keep, with their attributes as Chrome's flattened
//! `[name, value, ...]` list. Missing members are tolerated everywhere.

use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

/// One frame as the browser reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RawFrame {
    pub id: String,
    pub parent: Option<String>,
    /// `securityOrigin`; `"://"` for an opaque origin.
    pub origin: String,
    pub url: String,
    /// Set by the transport when the `<iframe>` element carries `sandbox`.
    pub sandboxed: bool,
}

/// One accessibility node, loosely typed.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RawAxNode {
    pub node_id: String,
    pub ignored: bool,
    pub role: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    /// `(type, value)` of the node's value.
    pub value: Option<(String, Value)>,
    pub properties: Vec<(String, String, Value)>,
    pub parent_id: Option<String>,
    pub child_ids: Vec<String>,
    pub backend: Option<u32>,
    pub frame_id: Option<String>,
}

/// One DOM element with the attributes the transport kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RawDomNode {
    pub backend: u32,
    pub tag: String,
    pub attrs: BTreeMap<String, String>,
}

/// Everything a transport saw, before any rule is applied.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct RawPage {
    pub title: String,
    pub url: String,
    pub frames: Vec<RawFrame>,
    pub ax: Vec<(String, Vec<RawAxNode>)>,
    pub dom: Vec<RawDomNode>,
}

/// A recording could not be understood.
#[derive(Debug, PartialEq, Eq)]
pub struct RawError(pub String);

impl std::fmt::Display for RawError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for RawError {}

fn str_of(v: &Value) -> Option<String> {
    match v.get("value") {
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    }
}

fn val_of(v: &Value) -> (String, Value) {
    let kind = v
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let value = v.get("value").cloned().unwrap_or(Value::Null);
    (kind, value)
}

impl RawPage {
    /// Parse a recording in the format above.
    pub fn from_json(v: &Value) -> Result<RawPage, RawError> {
        let obj = v
            .as_object()
            .ok_or_else(|| RawError("recording is not an object".into()))?;
        let mut page = RawPage {
            title: obj
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            url: obj
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            ..RawPage::default()
        };
        for f in obj
            .get("frames")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            page.frames.push(RawFrame {
                id: f.get("id").and_then(Value::as_str).unwrap_or("").to_owned(),
                parent: f.get("parentId").and_then(Value::as_str).map(str::to_owned),
                origin: f
                    .get("origin")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                url: f
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                sandboxed: f.get("sandboxed").and_then(Value::as_bool).unwrap_or(false),
            });
        }
        for t in obj
            .get("ax")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let frame = t
                .get("frameId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let mut nodes = Vec::new();
            for n in t
                .get("nodes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let mut properties = Vec::new();
                for p in n
                    .get("properties")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let (Some(name), Some(value)) =
                        (p.get("name").and_then(Value::as_str), p.get("value"))
                    {
                        let (kind, raw) = val_of(value);
                        let shown = str_of(value).unwrap_or_default();
                        properties.push((name.to_owned(), kind, raw));
                        let _ = shown;
                    }
                }
                nodes.push(RawAxNode {
                    node_id: n
                        .get("nodeId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    ignored: n.get("ignored").and_then(Value::as_bool).unwrap_or(false),
                    role: n.get("role").and_then(str_of),
                    name: n.get("name").and_then(str_of),
                    description: n.get("description").and_then(str_of),
                    value: n.get("value").map(val_of),
                    properties,
                    parent_id: n.get("parentId").and_then(Value::as_str).map(str::to_owned),
                    child_ids: n
                        .get("childIds")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default(),
                    backend: n
                        .get("backendDOMNodeId")
                        .and_then(Value::as_i64)
                        .filter(|i| *i >= 0)
                        .map(|i| i as u32),
                    frame_id: n.get("frameId").and_then(Value::as_str).map(str::to_owned),
                });
            }
            page.ax.push((frame, nodes));
        }
        for d in obj
            .get("dom")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let mut attrs = BTreeMap::new();
            if let Some(list) = d.get("attributes").and_then(Value::as_array) {
                let mut it = list.iter().filter_map(Value::as_str);
                while let (Some(k), Some(v)) = (it.next(), it.next()) {
                    attrs.insert(k.to_owned(), v.to_owned());
                }
            }
            if let Some(backend) = d.get("backendNodeId").and_then(Value::as_i64) {
                page.dom.push(RawDomNode {
                    backend: backend.max(0) as u32,
                    tag: d
                        .get("nodeName")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    attrs,
                });
            }
        }
        if page.frames.is_empty() {
            return Err(RawError("recording has no frames".into()));
        }
        if page.ax.is_empty() {
            return Err(RawError("recording has no accessibility trees".into()));
        }
        Ok(page)
    }
}
