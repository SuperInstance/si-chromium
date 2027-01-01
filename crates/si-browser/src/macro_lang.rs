//! Macros: a recorded trace that replays without a model.
//!
//! A macro is a sequence of steps addressed by *anchors* (role, name, link
//! target) rather than by room ids, which change from page to page. Each
//! step may carry an expectation (the URL or title afterwards, text on the
//! page) and the replay stops at the first step whose anchor cannot be
//! found or whose expectation fails.
//!
//! A macro whose steps include gated classes (committing a form, typing a
//! credential) is only run after an operator approves its hash. The
//! approval grants exactly those classes for exactly the macro's steps.
//!
//! Values that change from run to run (an email address, a search term)
//! are *slots*: `Fill("{{email}}")` is filled from the run's arguments.

use crate::sha256::{hex, sha256};
use crate::verb::Class;
use serde::{Deserialize, Serialize};
use si_page::model::PageSnapshot;
use si_page::room::Room;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// How a step finds its element on a future visit of the page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Anchor {
    /// The accessibility role, as Chrome reports it.
    pub role: String,
    /// The accessible name, compared case-insensitively.
    pub name: String,
    /// For links: the target, compared as a suffix.
    pub href: Option<String>,
}

/// What a step does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Click,
    /// The text to type. `{{slot}}` is replaced from the run's arguments.
    Fill(String),
    Select(String),
    Press(String),
}

/// What must hold after a step.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Expect {
    pub url_contains: Option<String>,
    pub title_contains: Option<String>,
    pub has_text: Option<String>,
}

/// One step.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MacroStep {
    pub anchor: Anchor,
    pub action: Action,
    pub expect: Option<Expect>,
    /// The capability class the step needed when it was recorded.
    pub class: Class,
}

/// A recorded, reusable trace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Macro {
    pub name: String,
    pub version: u32,
    /// The macro starts on a document whose URL begins with this.
    pub start_url_prefix: String,
    pub steps: Vec<MacroStep>,
    /// SHA-256 over the canonical JSON of everything above.
    pub hash: String,
}

/// A step the session recorded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedStep {
    pub anchor: Anchor,
    pub action: Action,
    pub class: Class,
    pub url_after: String,
    pub title_after: String,
}

impl Macro {
    /// Compile a recording into a macro and seal its hash.
    pub fn compile(name: &str, start_url: &str, recorded: Vec<RecordedStep>) -> Macro {
        let steps: Vec<MacroStep> = recorded
            .iter()
            .map(|r| {
                let mut expect = Expect::default();
                // a navigation after a click on a link is the link's own
                // doing; record it only when the step is not a click
                if !matches!(r.action, Action::Click) && r.url_after != start_url {
                    expect.url_contains = Some(path_tail(&r.url_after));
                }
                if !r.title_after.is_empty() && !matches!(r.action, Action::Click) {
                    expect.title_contains = Some(r.title_after.chars().take(40).collect());
                }
                MacroStep {
                    anchor: r.anchor.clone(),
                    action: r.action.clone(),
                    expect: if expect == Expect::default() {
                        None
                    } else {
                        Some(expect)
                    },
                    class: r.class,
                }
            })
            .collect();
        let mut m = Macro {
            name: name.to_owned(),
            version: 1,
            start_url_prefix: start_url.to_owned(),
            steps,
            hash: String::new(),
        };
        m.hash = m.compute_hash();
        m
    }

    fn unsigned_json(&self) -> String {
        let v = serde_json::json!({ "name": self.name, "version": self.version, "start_url_prefix": self.start_url_prefix, "steps": self.steps });
        // serde_json maps are sorted by key, so this is canonical
        v.to_string()
    }

    pub fn compute_hash(&self) -> String {
        hex(&sha256(self.unsigned_json().as_bytes()))
    }

    /// The hash is the hash of the macro's content.
    pub fn is_sealed(&self) -> bool {
        self.hash == self.compute_hash()
    }

    /// Whether the macro may start on `url`.
    pub fn matches_start(&self, url: &str) -> bool {
        url.starts_with(&self.start_url_prefix)
    }

    /// The classes in the macro that need a grant.
    pub fn gated_classes(&self) -> BTreeSet<Class> {
        self.steps
            .iter()
            .map(|s| s.class)
            .filter(|c| !matches!(c, Class::Read | Class::Navigate | Class::Interact))
            .collect()
    }

    /// Write the macro to a JSON file.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        std::fs::write(
            path,
            serde_json::to_string_pretty(self).expect("serializable"),
        )
    }

    /// Read a macro from a JSON file; refuses one whose hash does not
    /// match its content.
    pub fn load(path: &Path) -> Result<Macro, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let m: Macro =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        if !m.is_sealed() {
            return Err(format!(
                "{}: hash does not match its content; re-record or re-approve it",
                path.display()
            ));
        }
        Ok(m)
    }
}

fn path_tail(url: &str) -> String {
    let p = si_page::url::parse(url);
    let path = p.path_and_query();
    match path.rfind('/') {
        Some(i) if path.len() > 1 => path[i + 1..].to_owned(),
        _ => path,
    }
}

/// Resolve an anchor to a room id on the current page.
pub fn resolve(anchor: &Anchor, snap: &PageSnapshot, room: &Room) -> Option<String> {
    let by_node: std::collections::BTreeMap<si_page::NodeId, &String> =
        room.index.iter().map(|(id, n)| (*n, id)).collect();
    for n in &snap.nodes {
        if !n.role.as_str().eq_ignore_ascii_case(&anchor.role) {
            continue;
        }
        if !n.name.eq_ignore_ascii_case(&anchor.name) {
            continue;
        }
        if let Some(href) = &anchor.href {
            if !n.url.as_deref().is_some_and(|u| u.ends_with(href.as_str())) {
                continue;
            }
        }
        if let Some(id) = by_node.get(&n.id) {
            return Some((*id).clone());
        }
    }
    None
}

/// Fill `{{slot}}` placeholders from `args`.
pub fn fill_slots(text: &str, args: &BTreeMap<String, String>) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("{{") {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 2..];
        let Some(j) = tail.find("}}") else {
            return Err(format!("unclosed slot in `{text}`"));
        };
        let slot = &tail[..j];
        match args.get(slot) {
            Some(v) => out.push_str(v),
            None => return Err(format!("no argument for slot `{slot}`")),
        }
        rest = &tail[j + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Approved macro hashes, kept in a JSON file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalStore {
    #[serde(default)]
    pub approved: BTreeSet<String>,
}

impl ApprovalStore {
    pub fn load(path: &Path) -> ApprovalStore {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        std::fs::write(
            path,
            serde_json::to_string_pretty(self).expect("serializable"),
        )
    }

    pub fn approve(&mut self, m: &Macro) {
        self.approved.insert(m.hash.clone());
    }

    pub fn revoke(&mut self, m: &Macro) {
        self.approved.remove(&m.hash);
    }

    pub fn is_approved(&self, m: &Macro) -> bool {
        self.approved.contains(&m.hash)
    }
}

/// How a macro run went.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MacroRun {
    pub name: String,
    pub completed: bool,
    /// The index of the step that failed, if any.
    pub failed_at: Option<usize>,
    pub reason: Option<String>,
    pub steps: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Macro {
        Macro::compile(
            "signin",
            "file:///signin.html",
            vec![RecordedStep {
                anchor: Anchor {
                    role: "textbox".into(),
                    name: "Username or email address".into(),
                    href: None,
                },
                action: Action::Fill("{{email}}".into()),
                class: Class::Interact,
                url_after: "file:///signin.html".into(),
                title_after: "Sign in".into(),
            }],
        )
    }

    #[test]
    fn macro_is_sealed_and_detects_edits() {
        let m = sample();
        assert!(m.is_sealed());
        assert!(m.gated_classes().is_empty());
        let mut edited = m.clone();
        edited.steps[0].action = Action::Fill("attacker@x.org".into());
        assert!(!edited.is_sealed());
    }

    #[test]
    fn slots_fill_from_arguments() {
        let mut args = BTreeMap::new();
        args.insert("email".to_owned(), "ada@example.org".to_owned());
        assert_eq!(fill_slots("{{email}}", &args).unwrap(), "ada@example.org");
        assert_eq!(
            fill_slots("a {{x}} b {{x}}", &args).unwrap_err(),
            "no argument for slot `x`"
        );
        assert!(fill_slots("{{oops", &args).is_err());
    }

    #[test]
    fn anchors_resolve_on_a_real_page() {
        let recording: serde_json::Value =
            serde_json::from_str(include_str!("../../../fixtures/raw/signin.json")).unwrap();
        let src = si_cdp::RecordingSource::from_json(recording).unwrap();
        let room = si_page::room::build(
            &src.snapshot,
            None,
            None,
            &si_page::room::RoomBudget::default(),
        );
        assert_eq!(
            resolve(
                &Anchor {
                    role: "textbox".into(),
                    name: "password".into(),
                    href: None
                },
                &src.snapshot,
                &room
            )
            .as_deref(),
            Some("i2")
        );
        assert_eq!(
            resolve(
                &Anchor {
                    role: "link".into(),
                    name: "Products".into(),
                    href: Some("products.html".into())
                },
                &src.snapshot,
                &room
            )
            .as_deref(),
            Some("e2")
        );
        assert_eq!(
            resolve(
                &Anchor {
                    role: "link".into(),
                    name: "Products".into(),
                    href: Some("/elsewhere".into())
                },
                &src.snapshot,
                &room
            ),
            None
        );
        assert_eq!(
            resolve(
                &Anchor {
                    role: "button".into(),
                    name: "Nope".into(),
                    href: None
                },
                &src.snapshot,
                &room
            ),
            None
        );
    }
}
