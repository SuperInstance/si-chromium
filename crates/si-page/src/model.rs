//! The page model: what a page looks like after it has been ingested.
//!
//! A [`PageSnapshot`] is the only representation of a web page the rest of
//! the system ever sees. It is built from raw browser data (the accessibility
//! trees of every frame plus a few DOM facts) by [`crate::ingest`], which
//! applies the rules this crate exists to enforce:
//!
//! - **Redaction at ingest.** A credential field's value never enters the
//!   snapshot; neither does a URL's `user:password@` part or the value of a
//!   sensitive query parameter. Nothing downstream has to remember to hide
//!   them, because they are already gone.
//! - **Trust classification.** Every node carries the trust class of the
//!   frame it came from ([`Trust`]). A page's own content is untrusted input
//!   to begin with, and a cross-origin or sandboxed frame is more so.
//! - **Compaction.** Layout artifacts and text-run nodes are folded into
//!   their nearest kept ancestor, so a 107-node tree of 50 KB of JSON becomes
//!   a few dozen meaningful nodes.
//!
//! Everything a model or an agent reads is derived from a snapshot, and a
//! snapshot is plain data: it can be recorded, diffed, tested and served
//! from a file as easily as from a live browser.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Index of a node in [`PageSnapshot::nodes`].
pub type NodeId = u32;

/// How much a frame's content may be trusted.
///
/// This is the trust classification of the architecture's H3 side-channel,
/// applied one level above it so that it does not depend on the
/// side-channel existing. The accessibility tree is controlled by the page:
/// names, values and link targets are whatever the page wants them to be.
/// The class only says *which frame* content came from, so the room can
/// separate a site's own navigation from what an embedded third party
/// offers.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Trust {
    /// The top-level document: the page the user asked for.
    #[default]
    Main,
    /// A child frame whose origin equals the main frame's.
    SameOrigin,
    /// A child frame from another origin: an embedded third party.
    CrossOrigin,
    /// A child frame with a `sandbox` attribute. It may be same-origin on
    /// paper, but the page deliberately restricted it; treat it as a guest.
    Sandboxed,
}

impl Trust {
    /// The snake_case name used in JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            Trust::Main => "main",
            Trust::SameOrigin => "same_origin",
            Trust::CrossOrigin => "cross_origin",
            Trust::Sandboxed => "sandboxed",
        }
    }

    /// Content from this frame is part of the site the user is on.
    pub fn is_first_party(self) -> bool {
        matches!(self, Trust::Main | Trust::SameOrigin)
    }

    /// A human-readable name for room text.
    pub fn label(self) -> &'static str {
        match self {
            Trust::Main => "top-level document",
            Trust::SameOrigin => "same-origin frame",
            Trust::CrossOrigin => "cross-origin frame",
            Trust::Sandboxed => "sandboxed frame",
        }
    }
}

/// An accessibility role.
///
/// Known roles are enumerated so the room renderer can match on them;
/// anything else is kept verbatim as [`Role::Other`]. The names are the
/// ones Chrome reports (`RootWebArea`, `StaticText`, `LabelText` keep their
/// mixed case for that reason).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
#[allow(missing_docs)]
pub enum Role {
    RootWebArea,
    Link,
    Button,
    TextBox,
    ComboBox,
    CheckBox,
    Radio,
    RadioGroup,
    Switch,
    Slider,
    SpinButton,
    ListBox,
    Option,
    MenuItem,
    MenuItemCheckBox,
    MenuItemRadio,
    Tab,
    TabList,
    TabPanel,
    MenuBar,
    Menu,
    Heading,
    Paragraph,
    StaticText,
    LabelText,
    InlineTextBox,
    Generic,
    Image,
    Figure,
    Table,
    Row,
    Cell,
    ColumnHeader,
    RowHeader,
    List,
    ListItem,
    Navigation,
    Main,
    Banner,
    ContentInfo,
    Complementary,
    Form,
    Search,
    Region,
    Note,
    Article,
    Document,
    Toolbar,
    Separator,
    ProgressBar,
    Meter,
    Grid,
    TreeGrid,
    Tree,
    TreeItem,
    Group,
    ToolTip,
    Alert,
    AlertDialog,
    Dialog,
    Status,
    IFrame,
    Term,
    Definition,
    Time,
    Math,
    None,
    Other(String),
}

macro_rules! roles {
    ($($name:ident => $text:literal),* $(,)?) => {
        impl Role {
            /// Every known role, in declaration order.
            pub const ALL: &'static [Role] = &[$(Role::$name),*];

            /// The name Chrome reports for this role.
            pub fn as_str(&self) -> &str {
                match self { $(Role::$name => $text,)* Role::Other(s) => s }
            }

            /// Parse a role name as Chrome reports it. Unknown names become
            /// [`Role::Other`] with the name preserved.
            pub fn parse(name: &str) -> Role {
                match name { $($text => Role::$name,)* other => Role::Other(other.to_owned()) }
            }
        }
        impl From<Role> for String {
            fn from(role: Role) -> String { role.as_str().to_owned() }
        }
        impl TryFrom<String> for Role {
            type Error = String;
            fn try_from(s: String) -> Result<Role, String> { Ok(Role::parse(&s)) }
        }
    };
}

roles! {
    RootWebArea => "RootWebArea",
    Link => "link",
    Button => "button",
    TextBox => "textbox",
    ComboBox => "combobox",
    CheckBox => "checkbox",
    Radio => "radio",
    RadioGroup => "radiogroup",
    Switch => "switch",
    Slider => "slider",
    SpinButton => "spinbutton",
    ListBox => "listbox",
    Option => "option",
    MenuItem => "menuitem",
    MenuItemCheckBox => "menuitemcheckbox",
    MenuItemRadio => "menuitemradio",
    Tab => "tab",
    TabList => "tablist",
    TabPanel => "tabpanel",
    MenuBar => "menubar",
    Menu => "menu",
    Heading => "heading",
    Paragraph => "paragraph",
    StaticText => "StaticText",
    LabelText => "LabelText",
    InlineTextBox => "InlineTextBox",
    Generic => "generic",
    Image => "image",
    Figure => "figure",
    Table => "table",
    Row => "row",
    Cell => "cell",
    ColumnHeader => "columnheader",
    RowHeader => "rowheader",
    List => "list",
    ListItem => "listitem",
    Navigation => "navigation",
    Main => "main",
    Banner => "banner",
    ContentInfo => "contentinfo",
    Complementary => "complementary",
    Form => "form",
    Search => "search",
    Region => "region",
    Note => "note",
    Article => "article",
    Document => "document",
    Toolbar => "toolbar",
    Separator => "separator",
    ProgressBar => "progressbar",
    Meter => "meter",
    Grid => "grid",
    TreeGrid => "treegrid",
    Tree => "tree",
    TreeItem => "treeitem",
    Group => "group",
    ToolTip => "tooltip",
    Alert => "alert",
    AlertDialog => "alertdialog",
    Dialog => "dialog",
    Status => "status",
    IFrame => "iframe",
    Term => "term",
    Definition => "definition",
    Time => "time",
    Math => "math",
    None => "none",
}

impl Role {
    /// A role whose node is an exit: it navigates somewhere.
    pub fn is_link(&self) -> bool {
        matches!(self, Role::Link)
    }

    /// A role the user can type or choose a value for.
    pub fn is_field(&self) -> bool {
        matches!(
            self,
            Role::TextBox
                | Role::ComboBox
                | Role::CheckBox
                | Role::Radio
                | Role::Switch
                | Role::Slider
                | Role::SpinButton
                | Role::ListBox
                | Role::Search
        )
    }

    /// A landmark region: the page's own map of itself.
    pub fn is_landmark(&self) -> bool {
        matches!(
            self,
            Role::Navigation
                | Role::Main
                | Role::Banner
                | Role::ContentInfo
                | Role::Complementary
                | Role::Region
                | Role::Search
                | Role::Form
                | Role::Dialog
                | Role::AlertDialog
        )
    }

    /// Layout or text-run roles that never reach a snapshot as nodes.
    pub fn is_run(&self) -> bool {
        matches!(
            self,
            Role::StaticText | Role::LabelText | Role::InlineTextBox | Role::None
        )
    }
}

/// A node's value, after redaction.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Value {
    /// No value, or a value the page does not expose.
    #[default]
    None,
    Text(String),
    Number(f64),
    Bool(bool),
    /// A value that existed and was removed at ingest. Only credential
    /// fields carry this.
    Redacted,
}

/// The handful of accessibility states the room needs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Props {
    pub focusable: bool,
    pub focused: bool,
    pub editable: bool,
    pub settable: bool,
    pub required: bool,
    pub disabled: bool,
    pub selected: bool,
    pub modal: bool,
    pub assertive: bool,
    /// `aria-expanded` / `aria-checked`: `None` when not applicable.
    pub expanded: Option<bool>,
    pub checked: Option<bool>,
    /// `aria-invalid` is something other than `false`.
    pub invalid: bool,
    /// Heading level 1–9.
    pub level: Option<u8>,
    pub has_popup: bool,
}

/// One node of a page, after ingest.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Node {
    pub id: NodeId,
    /// Nearest **kept** ancestor (dropped nodes are skipped over).
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    /// Index into [`PageSnapshot::frames`].
    pub frame: u32,
    pub role: Role,
    /// Accessible name, sanitized and capped.
    pub name: String,
    /// Accessible description, sanitized and capped.
    pub description: String,
    /// Text runs folded up from dropped descendants, in document order.
    pub text: String,
    pub value: Value,
    pub props: Props,
    /// The link target, or a frame's URL. Already redacted.
    pub url: Option<String>,
    /// The browser's backend DOM node id, used to act on the node.
    pub backend: Option<u32>,
    /// A credential field: its value is [`Value::Redacted`] and filling it
    /// needs a grant.
    pub credential: bool,
}

impl Node {
    /// The text a reader would see for this node: its name if it has one,
    /// otherwise the folded text.
    pub fn label(&self) -> &str {
        if !self.name.is_empty() {
            &self.name
        } else {
            &self.text
        }
    }
}

/// A fact about a DOM element that the accessibility tree does not carry
/// and that safety needs: an input's type, a form's method, a link's
/// `download` flag, a frame's `sandbox` attribute.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct DomFact {
    /// Tag name, upper case (`INPUT`, `A`, `IFRAME`...).
    pub tag: String,
    pub input_type: Option<String>,
    pub autocomplete: Option<String>,
    pub name_attr: Option<String>,
    pub id_attr: Option<String>,
    pub href: Option<String>,
    pub target: Option<String>,
    pub download: bool,
    pub form_action: Option<String>,
    pub form_method: Option<String>,
    pub sandbox: bool,
    pub inputmode: Option<String>,
    pub editable: bool,
    pub testid: Option<String>,
}

/// One frame of the page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(missing_docs)]
pub struct FrameInfo {
    /// The browser's frame id.
    pub id: String,
    /// Index into [`PageSnapshot::frames`]; frame 0 is the main frame.
    pub parent: Option<u32>,
    pub trust: Trust,
    /// The origin the browser reports (`scheme://host:port`, or `://` for
    /// an opaque origin).
    pub origin: String,
    pub url: String,
}

/// What ingest did, for the record.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct SnapshotStats {
    /// Nodes in the raw accessibility trees, all frames together.
    pub raw_nodes: usize,
    /// Nodes kept in the snapshot.
    pub kept_nodes: usize,
    /// Text-run nodes folded into ancestors.
    pub folded_runs: usize,
    /// Nodes dropped because they were ignored or empty.
    pub dropped: usize,
    /// Values and URLs that had something removed.
    pub redactions: usize,
    /// Fields marked as credentials.
    pub credential_fields: usize,
}

/// A page, ingested: redacted, trust-tagged and compacted.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(missing_docs)]
pub struct PageSnapshot {
    /// The main frame's URL, redacted.
    pub url: String,
    pub title: String,
    /// `scheme://host:port` of the main frame.
    pub origin: String,
    pub frames: Vec<FrameInfo>,
    /// Kept nodes; `nodes[i].id == i`.
    pub nodes: Vec<Node>,
    /// DOM facts by backend node id, for the kept nodes that have them.
    pub facts: BTreeMap<u32, DomFact>,
    pub stats: SnapshotStats,
}

impl PageSnapshot {
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id as usize]
    }

    pub fn frame(&self, index: u32) -> &FrameInfo {
        &self.frames[index as usize]
    }

    /// The main frame's root node (role `RootWebArea`), if present.
    pub fn root(&self) -> Option<&Node> {
        self.nodes
            .iter()
            .find(|n| n.role == Role::RootWebArea && n.frame == 0)
    }

    /// The nearest ancestor, including `id` itself, that is a landmark.
    pub fn landmark_of(&self, id: NodeId) -> Option<NodeId> {
        let mut cur = Some(id);
        while let Some(i) = cur {
            let n = self.node(i);
            if n.role.is_landmark() {
                return Some(i);
            }
            cur = n.parent;
        }
        None
    }

    /// The form containing `id`, if any.
    pub fn form_of(&self, id: NodeId) -> Option<NodeId> {
        let mut cur = self.node(id).parent;
        while let Some(i) = cur {
            if self.node(i).role == Role::Form {
                return Some(i);
            }
            cur = self.node(i).parent;
        }
        None
    }

    /// Whether `id` sits inside a dialog.
    pub fn in_dialog(&self, id: NodeId) -> bool {
        let mut cur = self.node(id).parent;
        while let Some(i) = cur {
            if matches!(self.node(i).role, Role::Dialog | Role::AlertDialog) {
                return true;
            }
            cur = self.node(i).parent;
        }
        false
    }

    /// Depth-first order of kept node ids starting at `root`.
    pub fn descendents(&self, root: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut stack = vec![root];
        while let Some(i) = stack.pop() {
            out.push(i);
            for &c in self.node(i).children.iter().rev() {
                stack.push(c);
            }
        }
        out
    }

    /// The text of everything under `root`, runs joined by spaces, capped
    /// at `max_chars`.
    pub fn text_under(&self, root: NodeId, max_chars: usize) -> String {
        self.text_under_skipping(root, max_chars, |_| false)
    }

    /// Like [`text_under`], but whole subtrees whose root satisfies `skip`
    /// are left out (a room's text skips forms, whose fields it lists
    /// separately).
    pub fn text_under_skipping(
        &self,
        root: NodeId,
        max_chars: usize,
        skip: impl Fn(&Node) -> bool,
    ) -> String {
        let mut out = String::new();
        let mut stack = vec![root];
        while let Some(i) = stack.pop() {
            let n = self.node(i);
            if i != root && skip(n) {
                continue;
            }
            let piece = if n.name.is_empty() { &n.text } else { &n.name };
            if !piece.is_empty() {
                if !out.is_empty() && !out.ends_with(' ') {
                    out.push(' ');
                }
                out.push_str(piece);
                if out.chars().count() >= max_chars {
                    break;
                }
            }
            for &c in n.children.iter().rev() {
                stack.push(c);
            }
        }
        truncate_chars(&out, max_chars)
    }
}

/// Cut `s` to at most `max` characters, on a character boundary.
pub fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let cut: String = s.chars().take(max).collect();
        cut
    }
}

/// Invisible format characters that carry no content: zero-width spaces,
/// bidi controls, word joiners, the byte-order mark.
fn is_format(ch: char) -> bool {
    matches!(ch, '\u{00ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{feff}')
}

/// Remove control characters and collapse runs of whitespace.
pub fn sanitize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut pending_space = false;
    for ch in s.chars() {
        if ch.is_control() || is_format(ch) {
            if ch == '\n' || ch == '\t' {
                pending_space = true;
            }
            continue;
        }
        if ch.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space {
            if !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_round_trips_known_and_unknown_names() {
        for role in Role::ALL {
            assert_eq!(Role::parse(role.as_str()), *role);
        }
        let other = Role::parse("frobnicator");
        assert_eq!(other, Role::Other("frobnicator".into()));
        assert_eq!(serde_json::to_string(&other).unwrap(), "\"frobnicator\"");
        let back: Role = serde_json::from_str("\"frobnicator\"").unwrap();
        assert_eq!(back, other);
    }

    #[test]
    fn sanitize_collapses_whitespace_and_strips_controls() {
        assert_eq!(sanitize("  a\t\nb \u{7f} c  "), "a b c");
        assert_eq!(sanitize("\u{200b}x"), "x");
    }

    #[test]
    fn truncate_respects_character_boundaries() {
        assert_eq!(truncate_chars("héllo wörld", 5), "héllo");
        assert_eq!(truncate_chars("ab", 5), "ab");
    }

    #[test]
    fn snapshot_as_json_has_no_layout_artifacts() {
        // Hand-built snapshot with the two roles that must never appear.
        let snap = PageSnapshot {
            url: "https://example.org/".into(),
            title: "t".into(),
            origin: "https://example.org".into(),
            frames: vec![FrameInfo {
                id: "f".into(),
                parent: None,
                trust: Trust::Main,
                origin: "https://example.org".into(),
                url: "https://example.org/".into(),
            }],
            nodes: vec![Node {
                id: 0,
                parent: None,
                children: vec![],
                frame: 0,
                role: Role::Main,
                name: String::new(),
                description: String::new(),
                text: "hi".into(),
                value: Value::None,
                props: Props::default(),
                url: None,
                backend: Some(1),
                credential: false,
            }],
            facts: BTreeMap::new(),
            stats: SnapshotStats::default(),
        };
        let json = serde_json::to_string(&snap).unwrap();
        assert!(json.contains("\"role\":\"main\""));
        assert!(!json.contains("StaticText"));
    }
}
