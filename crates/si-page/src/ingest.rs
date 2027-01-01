//! Ingest: raw browser data in, a redacted, trust-tagged, compacted
//! [`PageSnapshot`] out.
//!
//! This is the one place where raw page data is touched. Everything the
//! rest of the system reads has been through here, so the rules below hold
//! everywhere, not only in the paths somebody remembered to protect:
//!
//! 1. **Frames are trust-classified** from the browser's frame tree
//!    ([`Trust`]). A sandboxed frame is a guest even when its origin would
//!    match.
//! 2. **Credential fields are found by joining the accessibility tree
//!    against the DOM.** Chrome reports a password box exactly like a
//!    username box (same role, same states), so the `type=password`
//!    attribute, the `autocomplete` hint, the field's `name`/`id` and
//!    finally its label decide. A credential field's value is replaced by
//!    [`Value::Redacted`] and the node is flagged so the capability gate can
//!    demand a grant before anything is typed into it.
//! 3. **URLs and text are redacted**: `user:password@` parts, the values of
//!    sensitive query parameters, and secret-shaped tokens in displayed
//!    text.
//! 4. **Layout is folded away.** Ignored nodes, text runs and label text
//!    never become nodes; their text is joined into the nearest kept
//!    ancestor. Empty anonymous boxes are pruned.

use crate::model::{
    DomFact, FrameInfo, Node, NodeId, PageSnapshot, Props, Role, SnapshotStats, Trust, Value,
};
use crate::raw::{RawAxNode, RawPage};
use crate::url::{self, redact_text, redact_url};
use serde_json::Value as Json;
use std::collections::{BTreeMap, HashMap};

/// Longest accessible name kept, in characters.
pub const MAX_NAME_CHARS: usize = 200;
/// Longest description kept.
pub const MAX_DESCRIPTION_CHARS: usize = 300;
/// Longest folded text kept per node.
pub const MAX_TEXT_CHARS: usize = 2_000;
/// Longest field value kept.
pub const MAX_VALUE_CHARS: usize = 500;

/// Ingest could not make sense of the raw data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestError {
    /// No frame had a parent, so there is no main frame.
    NoMainFrame,
    /// No accessibility tree for the main frame.
    NoMainTree(String),
}

impl std::fmt::Display for IngestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IngestError::NoMainFrame => write!(f, "no main frame in the recording"),
            IngestError::NoMainTree(id) => write!(f, "no accessibility tree for main frame {id}"),
        }
    }
}
impl std::error::Error for IngestError {}

/// Whether a field is a credential: a password, a one-time code, a card
/// number, an API key.
///
/// The DOM facts are authoritative when present; the accessible name is
/// the fallback, and it errs towards redacting.
pub fn is_credential(role: &Role, name: &str, fact: Option<&DomFact>) -> bool {
    if !role.is_field() {
        return false;
    }
    if let Some(f) = fact {
        if f.input_type.as_deref() == Some("password") {
            return true;
        }
        if let Some(ac) = &f.autocomplete {
            let a = ac.to_ascii_lowercase();
            if a.contains("password") || a.starts_with("cc-") || a == "one-time-code" {
                return true;
            }
        }
        const ATTR_MARKERS: &[&str] = &[
            "pass",
            "pwd",
            "secret",
            "token",
            "otp",
            "cvv",
            "csc",
            "card",
            "ssn",
            "apikey",
            "api_key",
            "privatekey",
            "private_key",
        ];
        let attr = format!(
            "{} {}",
            f.name_attr.as_deref().unwrap_or(""),
            f.id_attr.as_deref().unwrap_or("")
        )
        .to_ascii_lowercase();
        if ATTR_MARKERS.iter().any(|m| attr.contains(m)) {
            return true;
        }
    }
    const NAME_MARKERS: &[&str] = &[
        "password",
        "passcode",
        "passphrase",
        "one-time code",
        "one time code",
        "otp",
        "cvv",
        "csc",
        "security code",
        "card number",
        "credit card",
        "api key",
        "secret",
        "access token",
        "social security",
    ];
    let n = name.to_ascii_lowercase();
    NAME_MARKERS.iter().any(|m| n.contains(m))
}

fn fact_of(raw: &crate::raw::RawDomNode) -> DomFact {
    let g = |k: &str| raw.attrs.get(k).cloned();
    DomFact {
        tag: raw.tag.clone(),
        input_type: if raw.tag == "INPUT" { g("type") } else { None },
        autocomplete: g("autocomplete"),
        name_attr: g("name"),
        id_attr: g("id"),
        href: g("href"),
        target: g("target"),
        download: raw.attrs.contains_key("download"),
        form_action: g("action"),
        form_method: g("method").map(|m| m.to_ascii_uppercase()),
        sandbox: raw.tag == "IFRAME" && raw.attrs.contains_key("sandbox"),
        inputmode: g("inputmode"),
        editable: raw.tag == "TEXTAREA" || raw.attrs.contains_key("contenteditable"),
        testid: g("data-testid"),
    }
}

fn as_bool(v: &Json) -> Option<bool> {
    match v {
        Json::Bool(b) => Some(*b),
        Json::Number(n) => Some(n.as_f64().unwrap_or(0.0) != 0.0),
        Json::String(s) => match s.as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn props_of(raw: &RawAxNode, url_out: &mut Option<String>) -> Props {
    let mut p = Props::default();
    for (name, _kind, value) in &raw.properties {
        let b = || as_bool(value).unwrap_or(false);
        match name.as_str() {
            "focusable" => p.focusable = b(),
            "focused" => p.focused = b(),
            "editable" => p.editable = b() || value.as_str().is_some_and(|s| s != "false"),
            "settable" => p.settable = b(),
            "required" => p.required = b(),
            "disabled" => p.disabled = b(),
            "selected" => p.selected = b(),
            "modal" => p.modal = b(),
            "expanded" => p.expanded = as_bool(value),
            "checked" => p.checked = as_bool(value),
            "invalid" => p.invalid = value.as_str() != Some("false") && !value.is_null(),
            "level" => p.level = value.as_f64().map(|f| f.clamp(1.0, 9.0) as u8),
            "hasPopup" => p.has_popup = value.as_str().is_some_and(|s| !s.is_empty()),
            "live" => p.assertive = value.as_str() == Some("assertive"),
            "url" => {
                if let Some(s) = value.as_str() {
                    *url_out = Some(s.to_owned());
                }
            }
            _ => {}
        }
    }
    p
}

fn value_of(kind: &str, value: &Json) -> Value {
    match (kind, value) {
        ("integer", Json::Number(n)) | ("number", Json::Number(n)) => {
            Value::Number(n.as_f64().unwrap_or(f64::NAN))
        }
        ("boolean", _) => as_bool(value).map(Value::Bool).unwrap_or(Value::None),
        (_, Json::String(s)) => Value::Text(crate::model::truncate_chars(
            &crate::model::sanitize(s),
            MAX_VALUE_CHARS,
        )),
        _ => Value::None,
    }
}

fn is_empty_anonymous(role: &Role, n: &Node) -> bool {
    matches!(role, Role::Generic | Role::Other(_))
        && n.name.is_empty()
        && n.text.is_empty()
        && n.value == Value::None
        && n.url.is_none()
        && !n.props.focusable
        && !n.props.editable
        && !n.props.expanded.is_some()
}

/// Build a snapshot from raw browser data.
pub fn build(raw: &RawPage) -> Result<PageSnapshot, IngestError> {
    // --- frames -----------------------------------------------------------
    let root_idx = raw
        .frames
        .iter()
        .position(|f| {
            f.parent
                .as_deref()
                .map_or(true, |p| !raw.frames.iter().any(|x| x.id == p))
        })
        .ok_or(IngestError::NoMainFrame)?;
    let main_origin = {
        let o = &raw.frames[root_idx].origin;
        if o.is_empty() || o == "://" {
            url::parse(&raw.frames[root_idx].url).origin()
        } else {
            o.clone()
        }
    };
    let mut order = vec![root_idx];
    order.extend((0..raw.frames.len()).filter(|i| *i != root_idx));
    let mut id_to_index: HashMap<&str, u32> = HashMap::new();
    let mut frames: Vec<FrameInfo> = Vec::with_capacity(raw.frames.len());
    for (i, old_idx) in order.iter().enumerate() {
        id_to_index.insert(raw.frames[*old_idx].id.as_str(), i as u32);
    }
    for old_idx in order.iter() {
        let f = &raw.frames[*old_idx];
        let parent = f
            .parent
            .as_deref()
            .and_then(|p| id_to_index.get(p).copied());
        let trust = if *old_idx == root_idx {
            Trust::Main
        } else if f.sandboxed {
            Trust::Sandboxed
        } else if !f.origin.is_empty() && f.origin != "://" && f.origin == main_origin {
            Trust::SameOrigin
        } else {
            Trust::CrossOrigin
        };
        frames.push(FrameInfo {
            id: f.id.clone(),
            parent,
            trust,
            origin: f.origin.clone(),
            url: redact_url(&f.url).0,
        });
    }
    let main_id = raw.frames[root_idx].id.clone();

    // --- facts ------------------------------------------------------------
    let facts: BTreeMap<u32, DomFact> = raw.dom.iter().map(|d| (d.backend, fact_of(d))).collect();

    // --- nodes ------------------------------------------------------------
    struct Built {
        node: Node,
        raw_parent: Option<usize>,
    }
    let mut built: Vec<Built> = Vec::new();
    let mut raw_nodes = 0usize;
    let mut folded_runs = 0usize;
    let mut dropped = 0usize;
    let mut redactions = 0usize;
    let mut credential_fields = 0usize;
    // index of the first node of each tree in `built`, and per-tree maps
    let mut tree_base: Vec<usize> = Vec::new();
    let _ = &tree_base;

    for (frame_id, nodes) in &raw.ax {
        let Some(frame) = id_to_index.get(frame_id.as_str()).copied() else {
            dropped += nodes.len();
            raw_nodes += nodes.len();
            continue;
        };
        raw_nodes += nodes.len();
        tree_base.push(built.len());
        let by_id: HashMap<&str, usize> = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.node_id.as_str(), i))
            .collect();
        // pass 1: which raw nodes are kept
        let keep: Vec<bool> = nodes
            .iter()
            .map(|n| {
                let role = Role::parse(n.role.as_deref().unwrap_or("none"));
                !n.ignored && !role.is_run()
            })
            .collect();
        // nearest kept raw ancestor
        let mut kept_ancestor: Vec<Option<usize>> = vec![None; nodes.len()];
        for (i, n) in nodes.iter().enumerate() {
            let mut cur = n.parent_id.as_deref().and_then(|p| by_id.get(p).copied());
            while let Some(c) = cur {
                if keep[c] {
                    kept_ancestor[i] = Some(c);
                    break;
                }
                cur = nodes[c]
                    .parent_id
                    .as_deref()
                    .and_then(|p| by_id.get(p).copied());
            }
        }
        // pass 2: fold text runs into their nearest kept ancestor
        let mut folded: Vec<String> = vec![String::new(); nodes.len()];
        for (i, n) in nodes.iter().enumerate() {
            if keep[i] {
                continue;
            }
            let Some(text) = &n.name else { continue };
            // A text run's layout box repeats the run's own text; fold it
            // only when the run above it was not itself a run.
            if n.role.as_deref() == Some("InlineTextBox") {
                if let Some(parent) = n.parent_id.as_deref().and_then(|p| by_id.get(p).copied()) {
                    if matches!(
                        nodes[parent].role.as_deref(),
                        Some("StaticText") | Some("LabelText")
                    ) {
                        dropped += 1;
                        continue;
                    }
                }
            }
            let target = kept_ancestor[i];
            let Some(t) = target else {
                dropped += 1;
                continue;
            };
            let piece = crate::model::sanitize(text);
            if piece.is_empty() {
                dropped += 1;
                continue;
            }
            let slot = &mut folded[t];
            if !slot.is_empty()
                && !slot.ends_with(' ')
                && !piece.starts_with(|c: char| c.is_ascii_punctuation())
            {
                slot.push(' ');
            }
            slot.push_str(&piece);
            folded_runs += 1;
        }
        // pass 3: build kept nodes
        let mut raw_to_built: HashMap<usize, usize> = HashMap::new();
        for (i, n) in nodes.iter().enumerate() {
            if !keep[i] {
                if n.ignored {
                    dropped += 1;
                }
                continue;
            }
            let role = Role::parse(n.role.as_deref().unwrap_or("none"));
            let mut url_out = None;
            let props = props_of(n, &mut url_out);
            let backend = n.backend.filter(|b| facts.contains_key(b));
            let fact = backend.and_then(|b| facts.get(&b));
            let name = crate::model::truncate_chars(
                &crate::model::sanitize(n.name.as_deref().unwrap_or("")),
                MAX_NAME_CHARS,
            );
            let description = crate::model::truncate_chars(
                &crate::model::sanitize(n.description.as_deref().unwrap_or("")),
                MAX_DESCRIPTION_CHARS,
            );
            let credential = is_credential(&role, &name, fact);
            let value = if credential {
                Value::Redacted
            } else {
                match &n.value {
                    Some((kind, v)) => value_of(kind, v),
                    None => Value::None,
                }
            };
            if credential {
                credential_fields += 1;
            }
            raw_to_built.insert(i, built.len());
            built.push(Built {
                node: Node {
                    id: 0,
                    parent: None,
                    children: Vec::new(),
                    frame,
                    role,
                    name,
                    description,
                    text: crate::model::truncate_chars(&folded[i], MAX_TEXT_CHARS),
                    value,
                    props,
                    url: url_out,
                    backend,
                    credential,
                },
                raw_parent: kept_ancestor[i].and_then(|a| raw_to_built.get(&a).copied()),
            });
        }
    }
    if tree_base.is_empty() {
        return Err(IngestError::NoMainTree(main_id));
    }

    // pass 4: prune empty anonymous boxes that have no kept children
    let children_of: Vec<Vec<usize>> = {
        let mut c = vec![Vec::new(); built.len()];
        for (i, b) in built.iter().enumerate() {
            if let Some(p) = b.raw_parent {
                c[p].push(i);
            }
        }
        c
    };
    let mut pruned = vec![false; built.len()];
    loop {
        let mut any = false;
        for (i, b) in built.iter().enumerate() {
            let live_children = children_of[i].iter().any(|c| !pruned[*c]);
            if !pruned[i] && !live_children && is_empty_anonymous(&b.node.role, &b.node) {
                pruned[i] = true;
                dropped += 1;
                any = true;
            }
        }
        if !any {
            break;
        }
    }

    // pass 5: final ids, parents, children, redaction
    let mut final_index: Vec<Option<NodeId>> = vec![None; built.len()];
    let mut next_id: NodeId = 0;
    for i in 0..built.len() {
        if !pruned[i] {
            final_index[i] = Some(next_id);
            next_id += 1;
        }
    }
    let mut nodes: Vec<Node> = Vec::with_capacity(next_id as usize);
    for i in 0..built.len() {
        if pruned[i] {
            continue;
        }
        let mut n = built[i].node.clone();
        n.id = final_index[i].unwrap_or(0);
        let (u, r1) = match &n.url {
            Some(u) => {
                let (s, c) = redact_url(u);
                (Some(s), c)
            }
            None => (None, 0),
        };
        n.url = u;
        let (t, r2) = redact_text(&n.text);
        n.text = t;
        let (m, r3) = redact_text(&n.name);
        n.name = m;
        let (d, r4) = redact_text(&n.description);
        n.description = d;
        redactions += r1 + r2 + r3 + r4;
        let mut p = built[i].raw_parent;
        n.parent = loop {
            match p {
                Some(pi) if pruned[pi] => p = built[pi].raw_parent,
                Some(pi) => break final_index[pi],
                None => break None,
            }
        };
        nodes.push(n);
    }
    for i in 0..nodes.len() {
        if let Some(p) = nodes[i].parent {
            nodes[p as usize].children.push(i as NodeId);
        }
    }

    let (url, r) = redact_url(&raw.url);
    redactions += r;
    let (title, r) = redact_text(&crate::model::sanitize(&raw.title));
    redactions += r;

    let used_backends: std::collections::BTreeSet<u32> =
        nodes.iter().filter_map(|n| n.backend).collect();
    let facts: BTreeMap<u32, DomFact> = facts
        .into_iter()
        .filter(|(b, _)| used_backends.contains(b))
        .collect();

    Ok(PageSnapshot {
        url,
        title: crate::model::truncate_chars(&title, MAX_NAME_CHARS),
        origin: url::parse(&raw.frames[root_idx].url).origin(),
        frames,
        nodes,
        facts,
        stats: SnapshotStats {
            raw_nodes,
            kept_nodes: next_id as usize,
            folded_runs,
            dropped,
            redactions,
            credential_fields,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_rules() {
        let pw = DomFact {
            tag: "INPUT".into(),
            input_type: Some("password".into()),
            ..Default::default()
        };
        assert!(is_credential(&Role::TextBox, "Username", Some(&pw)));
        let cc = DomFact {
            tag: "INPUT".into(),
            autocomplete: Some("cc-number".into()),
            ..Default::default()
        };
        assert!(is_credential(&Role::TextBox, "Number", Some(&cc)));
        let named = DomFact {
            tag: "INPUT".into(),
            name_attr: Some("api_key".into()),
            ..Default::default()
        };
        assert!(is_credential(&Role::TextBox, "Key", Some(&named)));
        assert!(is_credential(&Role::TextBox, "One-time code", None));
        let plain = DomFact {
            tag: "INPUT".into(),
            input_type: Some("text".into()),
            ..Default::default()
        };
        assert!(!is_credential(
            &Role::TextBox,
            "Username or email address",
            Some(&plain)
        ));
        assert!(!is_credential(&Role::Button, "Password options", None));
        assert!(!is_credential(&Role::Link, "Reset password", None));
    }
}
