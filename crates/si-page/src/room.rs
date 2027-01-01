//! The room: what an agent is shown instead of a page.
//!
//! A page is thousands of nodes; a room is a title, a handful of ranked
//! exits, the forms and controls that matter, the main text within a
//! budget, and whatever the navigation history knows about loops. It is
//! built from a [`PageSnapshot`] and a goal, under a [`RoomBudget`].
//!
//! The room is **task-conditioned**. Exits are scored against the goal's
//! words and against where they sit on the page (a link in the main
//! content beats one in the footer), and penalized when the agent has
//! already been there. Each exit carries a ternary rank in the spirit of
//! the ecosystem's MUD algebra: `+1` promising, `0` neutral, `-1` visited,
//! off-topic or third-party.
//!
//! The room is **progressively disclosed**. A field's options, an exit's
//! full URL and surrounding text, and the rest of a long article are one
//! [`describe`] or [`text_chunk`] call away, so the first view can stay
//! small without losing anything for good.

use crate::model::{Node, NodeId, PageSnapshot, Role, Trust, Value};
use crate::nav::NavHistory;
use crate::rank;
use crate::url;
use std::collections::BTreeMap;

/// How much a room may contain.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RoomBudget {
    /// Exits listed before the rest are summarized.
    pub max_exits: usize,
    /// Objects (forms, buttons, alerts...) listed before the rest are summarized.
    pub max_objects: usize,
    /// Fields listed per form before the rest are counted.
    pub max_fields_per_form: usize,
    /// Characters of main text shown.
    pub max_text_chars: usize,
    /// Characters of a name shown before it is cut.
    pub max_name_chars: usize,
}

impl Default for RoomBudget {
    fn default() -> Self {
        RoomBudget {
            max_exits: 24,
            max_objects: 16,
            max_fields_per_form: 10,
            max_text_chars: 1_000,
            max_name_chars: 80,
        }
    }
}

/// Where on the page a thing sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Region {
    Main,
    Navigation,
    Banner,
    Footer,
    Complementary,
    Dialog,
    Frame(Trust),
    Other,
}

impl Region {
    pub fn label(self) -> &'static str {
        match self {
            Region::Main => "main",
            Region::Navigation => "navigation",
            Region::Banner => "header",
            Region::Footer => "footer",
            Region::Complementary => "sidebar",
            Region::Dialog => "dialog",
            Region::Frame(_) => "embedded frame",
            Region::Other => "page",
        }
    }

    fn prior(self) -> f32 {
        match self {
            Region::Main => 0.6,
            Region::Other | Region::Dialog => 0.3,
            Region::Navigation => 0.2,
            Region::Banner | Region::Complementary => 0.0,
            Region::Footer => -0.4,
            Region::Frame(Trust::SameOrigin) => 0.0,
            Region::Frame(_) => -1.0,
        }
    }
}

/// A way out of the room: a link.
#[derive(Clone, Debug, PartialEq)]
pub struct Exit {
    pub id: String,
    pub node: NodeId,
    pub name: String,
    /// Full target, redacted.
    pub url: String,
    /// What the room shows: a path for same-site links, host and path otherwise.
    pub display_url: String,
    pub trust: Trust,
    pub region: Region,
    pub score: f32,
    pub rank: i8,
    pub external: bool,
    pub download: bool,
    pub backend: Option<u32>,
}

/// Something the agent can act on inside the room.
#[derive(Clone, Debug, PartialEq)]
pub enum ObjectKind {
    Form,
    Button,
    Field,
    Alert,
    Dialog,
    Table { rows: usize },
}

impl ObjectKind {
    pub fn label(&self) -> &'static str {
        match self {
            ObjectKind::Form => "form",
            ObjectKind::Button => "button",
            ObjectKind::Field => "field",
            ObjectKind::Alert => "alert",
            ObjectKind::Dialog => "dialog",
            ObjectKind::Table { .. } => "table",
        }
    }
}

/// An input inside a form, or on its own.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub id: String,
    pub node: NodeId,
    pub role: Role,
    pub name: String,
    pub value: Value,
    pub credential: bool,
    pub required: bool,
    pub checked: Option<bool>,
    pub options: Vec<String>,
    pub backend: Option<u32>,
}

/// A button. `submits` is set when it sits inside a form.
#[derive(Clone, Debug, PartialEq)]
pub struct Button {
    pub id: String,
    pub node: NodeId,
    pub name: String,
    pub submits: bool,
    pub backend: Option<u32>,
}

/// A form, a control, a notice.
#[derive(Clone, Debug, PartialEq)]
pub struct Object {
    pub id: String,
    pub node: NodeId,
    pub kind: ObjectKind,
    pub name: String,
    pub text: String,
    pub trust: Trust,
    pub region: Region,
    pub fields: Vec<Field>,
    /// Fields not listed because of the budget.
    pub more_fields: usize,
    pub buttons: Vec<Button>,
    pub backend: Option<u32>,
}

/// The answer to "look closer".
#[derive(Clone, Debug, PartialEq)]
pub enum Detail {
    Exit {
        id: String,
        name: String,
        url: String,
        region: &'static str,
        context: String,
    },
    Object(Box<Object>),
    Field(Field),
    Button(Button),
    /// Every exit, in rank order, as `(id, name, display url, rank)`.
    Exits(Vec<(String, String, String, i8)>),
    /// A run of main text starting at `offset`.
    Text {
        offset: usize,
        total: usize,
        text: String,
    },
}

/// Sizes, for the record and for the benchmark harness.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RoomStats {
    pub exits_shown: usize,
    pub exits_total: usize,
    pub objects_shown: usize,
    pub objects_total: usize,
    pub text_chars: usize,
    pub text_total_chars: usize,
    /// Characters of the rendered room.
    pub rendered_chars: usize,
    /// A rough token count (rendered characters / 4). An estimate: the
    /// real count depends on the model's tokenizer.
    pub est_tokens: usize,
}

/// A page as an agent sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct Room {
    pub title: String,
    pub url: String,
    pub origin: String,
    pub goal: Option<String>,
    pub frames: BTreeMap<Trust, usize>,
    pub alerts: Vec<String>,
    /// Ranked, best first.
    pub exits: Vec<Exit>,
    pub exits_total: usize,
    pub objects: Vec<Object>,
    pub objects_total: usize,
    pub text: String,
    pub text_total: usize,
    pub notes: Vec<String>,
    pub stats: RoomStats,
    /// Room id (`e3`, `i2`, `o1`, `b1`) to snapshot node.
    pub index: BTreeMap<String, NodeId>,
}

/// The verbs an agent has, in the spelling the session accepts.
pub const VERBS: &str = "look [id] | go <exit> | goto <url> | click <id> | fill <field> \"value\" | select <field> \"option\" | press <key> | scroll <up|down> | back | forward | reload | read <offset>";

fn cut(s: &str, max: usize) -> String {
    let t = crate::model::truncate_chars(s, max);
    if t.chars().count() < s.chars().count() {
        format!("{t}...")
    } else {
        t
    }
}

fn region_of(snap: &PageSnapshot, id: NodeId) -> Region {
    let trust = snap.frame(snap.node(id).frame).trust;
    if !trust.is_first_party() {
        return Region::Frame(trust);
    }
    if snap.in_dialog(id) {
        return Region::Dialog;
    }
    match snap.landmark_of(id).map(|l| &snap.node(l).role) {
        Some(Role::Main) => Region::Main,
        Some(Role::Navigation) | Some(Role::TabList) | Some(Role::MenuBar) => Region::Navigation,
        Some(Role::Banner) => Region::Banner,
        Some(Role::ContentInfo) => Region::Footer,
        Some(Role::Complementary) => Region::Complementary,
        Some(Role::Dialog | Role::AlertDialog) => Region::Dialog,
        _ => Region::Other,
    }
}

fn display_url(page_origin: &str, url: &str) -> (String, bool) {
    let p = url::parse(url);
    let external = !p.origin().is_empty() && p.origin() != page_origin;
    let shown = if external {
        let mut s = format!("{}{}", p.host, p.path);
        if !p.query.is_empty() {
            s.push_str("?...");
        }
        s
    } else {
        let s = p.path_and_query();
        if s.is_empty() || s == "/" {
            if p.scheme.is_empty() {
                String::new()
            } else {
                "/".to_owned()
            }
        } else {
            s
        }
    };
    (cut(&shown, 60), external)
}

fn options_of(snap: &PageSnapshot, id: NodeId) -> Vec<String> {
    snap.descendents(id)
        .into_iter()
        .filter(|&d| snap.node(d).role == Role::Option)
        .filter_map(|d| {
            let n = snap.node(d);
            let s = n.label().to_owned();
            if s.is_empty() {
                None
            } else {
                Some(crate::model::truncate_chars(&s, 60))
            }
        })
        .take(40)
        .collect()
}

fn field_of(snap: &PageSnapshot, id: NodeId, n: usize) -> Field {
    let node = snap.node(id);
    Field {
        id: format!("i{n}"),
        node: id,
        role: node.role.clone(),
        name: node.label().to_owned(),
        value: node.value.clone(),
        credential: node.credential,
        required: node.props.required,
        checked: node.props.checked,
        options: if node.role == Role::ComboBox || node.role == Role::ListBox {
            options_of(snap, id)
        } else {
            Vec::new()
        },
        backend: node.backend,
    }
}

/// Build the room for `snap`.
pub fn build(
    snap: &PageSnapshot,
    goal: Option<&str>,
    history: Option<&NavHistory>,
    budget: &RoomBudget,
) -> Room {
    let goal_tokens = goal.map(rank::tokenize).unwrap_or_default();
    let mut index: BTreeMap<String, NodeId> = BTreeMap::new();
    let mut frames: BTreeMap<Trust, usize> = BTreeMap::new();
    for f in &snap.frames {
        *frames.entry(f.trust).or_insert(0) += 1;
    }

    // --- alerts -----------------------------------------------------------
    let mut alerts = Vec::new();
    for n in &snap.nodes {
        if matches!(n.role, Role::Alert | Role::AlertDialog | Role::Status)
            && snap.frame(n.frame).trust.is_first_party()
        {
            let t = snap.text_under(n.id, 200);
            if !t.is_empty() {
                alerts.push(t);
            }
        }
    }

    // --- exits ------------------------------------------------------------
    struct RawExit {
        node: NodeId,
        name: String,
        url: String,
        display: String,
        external: bool,
        region: Region,
        trust: Trust,
    }
    let mut raw_exits: Vec<RawExit> = Vec::new();
    for n in &snap.nodes {
        let Some(u) = &n.url else { continue };
        if n.role != Role::Link && !(n.role == Role::Image && n.backend.is_some()) {
            continue;
        }
        let trust = snap.frame(n.frame).trust;
        if !trust.is_first_party() && raw_exits.len() > budget.max_exits * 8 {
            continue;
        }
        let name = {
            let base = n.label().to_owned();
            if base.is_empty() {
                snap.text_under(n.id, 80)
            } else {
                base
            }
        };
        let (display, external) = display_url(&snap.origin, u);
        raw_exits.push(RawExit {
            node: n.id,
            name,
            url: u.clone(),
            display,
            external,
            region: region_of(snap, n.id),
            trust,
        });
    }
    let mut scored: Vec<(f32, usize)> = raw_exits
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let mut hay = rank::tokenize(&e.name);
            hay.extend(rank::tokenize(&url::parse(&e.url).path));
            let p = url::parse(&e.url);
            if !p.host.is_empty() {
                hay.extend(rank::tokenize(&p.host));
            }
            let mut score = 2.0 * rank::lexical(&goal_tokens, &hay) + e.region.prior();
            if e.external {
                score -= 0.3;
            }
            if history.is_some_and(|h| h.lookup(&e.url).visited) {
                score -= 1.0;
            } else if history.is_some_and(|h| h.lookup(&e.url).pattern_times >= 2) {
                score -= 0.4;
            }
            if goal_tokens.is_empty() && e.region == Region::Main {
                score += 0.5;
            }
            if rank::is_pagination(&e.name) && !goal_tokens.is_empty() {
                score += 0.2;
            }
            // rounded so that equal scores tie-break on document order
            // rather than on floating-point noise
            ((score * 1_000.0).round() / 1_000.0, i)
        })
        .collect();
    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.1.cmp(&b.1))
    });
    let total_exits = raw_exits.len();
    let mut exits: Vec<Exit> = Vec::new();
    // ids follow document order so they do not move when the goal changes
    let mut shown = vec![false; raw_exits.len()];
    for &(score, i) in scored.iter().take(budget.max_exits) {
        shown[i] = true;
        let e = &raw_exits[i];
        let rank = if score >= 1.0 {
            1
        } else if score <= -0.5 {
            -1
        } else {
            0
        };
        let id = format!("e{}", i + 1);
        index.insert(id.clone(), e.node);
        exits.push(Exit {
            id,
            node: e.node,
            name: cut(&e.name, budget.max_name_chars),
            url: e.url.clone(),
            display_url: e.display.clone(),
            trust: e.trust,
            region: e.region,
            score,
            rank,
            external: e.external,
            download: snap
                .node(e.node)
                .backend
                .and_then(|b| snap.facts.get(&b))
                .is_some_and(|f| f.download),
            backend: snap.node(e.node).backend,
        });
    }
    // unshown exits still get ids, for "look exits"
    for (i, e) in raw_exits.iter().enumerate() {
        if !shown[i] {
            index.insert(format!("e{}", i + 1), e.node);
        }
    }

    // --- objects ----------------------------------------------------------
    let mut objects: Vec<Object> = Vec::new();
    let mut field_n = 0usize;
    let mut button_n = 0usize;
    let mut in_form_object: Vec<bool> = vec![false; snap.nodes.len()];
    let mut is_object: Vec<bool> = vec![false; snap.nodes.len()];
    let mut total_objects = 0usize;
    let mut more_objects = 0usize;

    // forms first
    for n in &snap.nodes {
        if n.role != Role::Form || !snap.frame(n.frame).trust.is_first_party() {
            continue;
        }
        total_objects += 1;
        let desc = snap.descendents(n.id);
        let mut fields = Vec::new();
        let mut more_fields = 0usize;
        for &d in &desc {
            let f = snap.node(d);
            if d != n.id && f.role.is_field() {
                field_n += 1;
                if fields.len() < budget.max_fields_per_form {
                    let mut fld = field_of(snap, d, field_n);
                    fld.id = format!("i{field_n}");
                    index.insert(fld.id.clone(), d);
                    fields.push(fld);
                } else {
                    more_fields += 1;
                }
                in_form_object[d as usize] = true;
            }
        }
        let mut buttons = Vec::new();
        for &d in &desc {
            let b = snap.node(d);
            if b.role == Role::Button {
                button_n += 1;
                let id = format!("b{button_n}");
                index.insert(id.clone(), d);
                buttons.push(Button {
                    id,
                    node: d,
                    name: b.label().to_owned(),
                    submits: true,
                    backend: b.backend,
                });
                in_form_object[d as usize] = true;
            }
        }
        // Chrome names a form by concatenating its labels; that is not a
        // name worth showing when the fields are listed right below it.
        let name = {
            let base = n.label().to_owned();
            let repeats_field = fields
                .iter()
                .any(|f| !f.name.is_empty() && base.contains(f.name.as_str()));
            if base.is_empty() || base.chars().count() > 40 || (fields.len() >= 2 && repeats_field)
            {
                format!("({} fields)", fields.len() + more_fields)
            } else {
                base
            }
        };
        if objects.len() < budget.max_objects {
            is_object[n.id as usize] = true;
            let id = format!("o{}", objects.len() + 1);
            index.insert(id.clone(), n.id);
            objects.push(Object {
                id,
                node: n.id,
                kind: ObjectKind::Form,
                name,
                text: String::new(),
                trust: snap.frame(n.frame).trust,
                region: region_of(snap, n.id),
                fields,
                more_fields,
                buttons,
                backend: n.backend,
            });
        } else {
            more_objects += 1;
        }
    }
    // then everything else that acts, in document order
    for n in &snap.nodes {
        if !snap.frame(n.frame).trust.is_first_party()
            || in_form_object[n.id as usize]
            || is_object[n.id as usize]
        {
            continue;
        }
        let kind = match &n.role {
            Role::Button => Some(ObjectKind::Button),
            r if r.is_field() => Some(ObjectKind::Field),
            // alerts are already shown as "!" lines; an object would repeat them
            Role::Alert | Role::AlertDialog => None,
            Role::Dialog => Some(ObjectKind::Dialog),
            Role::Table => Some(ObjectKind::Table {
                rows: snap
                    .descendents(n.id)
                    .iter()
                    .filter(|d| snap.node(**d).role == Role::Row)
                    .count(),
            }),
            _ => None,
        };
        let Some(kind) = kind else { continue };
        total_objects += 1;
        if objects.len() >= budget.max_objects {
            more_objects += 1;
            continue;
        }
        is_object[n.id as usize] = true;
        let id = format!("o{}", objects.len() + 1);
        index.insert(id.clone(), n.id);
        let text = match &kind {
            ObjectKind::Alert | ObjectKind::Dialog | ObjectKind::Table { .. } => {
                snap.text_under(n.id, 200)
            }
            _ => String::new(),
        };
        let mut fields = Vec::new();
        if matches!(kind, ObjectKind::Field) {
            field_n += 1;
            let mut f = field_of(snap, n.id, field_n);
            f.id = format!("i{field_n}");
            index.insert(f.id.clone(), n.id);
            fields.push(f);
        }
        let name = if matches!(kind, ObjectKind::Alert | ObjectKind::Dialog) {
            String::new()
        } else {
            n.label().to_owned()
        };
        objects.push(Object {
            id,
            node: n.id,
            kind,
            name,
            text,
            trust: snap.frame(n.frame).trust,
            region: region_of(snap, n.id),
            fields,
            more_fields: 0,
            buttons: Vec::new(),
            backend: n.backend,
        });
    }
    let _ = more_objects;
    // buttons outside forms get ids too
    for o in objects.iter_mut() {
        if o.kind == ObjectKind::Button {
            button_n += 1;
            let id = format!("b{button_n}");
            index.insert(id.clone(), o.node);
            o.buttons.push(Button {
                id,
                node: o.node,
                name: o.name.clone(),
                submits: false,
                backend: o.backend,
            });
        }
    }

    // --- text -------------------------------------------------------------
    let main_node = snap
        .nodes
        .iter()
        .find(|n| n.role == Role::Main && n.frame == 0)
        .map(|n| n.id);
    let text_root = main_node.or_else(|| snap.root().map(|r| r.id));
    let (text, text_total) = match text_root {
        Some(r) => {
            let skip =
                |n: &Node| n.role == Role::Form || n.role.is_field() || n.role == Role::LabelText;
            let full = snap.text_under_skipping(r, budget.max_text_chars + 1, skip);
            let total = snap
                .text_under_skipping(r, usize::MAX, skip)
                .chars()
                .count();
            (cut(&full, budget.max_text_chars), total)
        }
        None => (String::new(), 0),
    };

    // --- notes ------------------------------------------------------------
    let mut notes = Vec::new();
    if let Some(h) = history {
        let v = h.lookup(&snap.url);
        if v.is_revisit {
            notes.push(format!(
                "Back at this document (visit {}; {} steps since the last one).",
                v.times,
                v.steps_since_last.unwrap_or(0)
            ));
        }
        if v.pattern_times >= 3 {
            notes.push(format!(
                "{} arrivals share this page's URL pattern: pagination, or a trap?",
                v.pattern_times
            ));
        }
        if let Some(len) = h.cycle(8) {
            notes.push(format!(
                "The last steps repeat every {len} page(s): you are going in circles."
            ));
        }
    }

    let mut room = Room {
        title: cut(&snap.title, budget.max_name_chars * 2),
        url: snap.url.clone(),
        origin: snap.origin.clone(),
        goal: goal.map(str::to_owned),
        frames,
        alerts,
        exits,
        exits_total: total_exits,
        objects,
        objects_total: total_objects,
        text,
        text_total,
        notes,
        stats: RoomStats::default(),
        index,
    };
    room.stats.exits_shown = room.exits.len();
    room.stats.exits_total = total_exits;
    room.stats.objects_shown = room.objects.len();
    room.stats.objects_total = total_objects;
    room.stats.text_chars = room.text.chars().count();
    room.stats.text_total_chars = text_total;
    room.stats.rendered_chars = render(&room).chars().count();
    room.stats.est_tokens = room.stats.rendered_chars / 4;
    room
}

/// Render a room as the text an agent reads.
pub fn render(room: &Room) -> String {
    let mut s = String::new();
    s.push_str("Room: ");
    s.push_str(&room.title);
    s.push('\n');
    s.push_str("URL: ");
    s.push_str(&room.url);
    s.push('\n');
    if room.frames.values().sum::<usize>() > 1 {
        let parts: Vec<String> = [Trust::SameOrigin, Trust::CrossOrigin, Trust::Sandboxed]
            .iter()
            .filter_map(|t| room.frames.get(t).map(|n| format!("{n} {}", t.label())))
            .collect();
        if !parts.is_empty() {
            s.push_str(&format!(
                "Trust: {} ({}); embedded frames are listed but not entered\n",
                Trust::Main.label(),
                parts.join(", ")
            ));
        }
    }
    if let Some(g) = &room.goal {
        s.push_str("Goal: ");
        s.push_str(g);
        s.push('\n');
    }
    for a in &room.alerts {
        s.push_str("! ");
        s.push_str(a);
        s.push('\n');
    }
    if !room.exits.is_empty() || room.exits_total > 0 {
        s.push_str(
            "Exits (best first; +1 promising, 0 neutral, -1 visited, off-topic or third-party):\n",
        );
        for e in &room.exits {
            s.push_str(&format!(
                " {} \"{}\" {} [{}{}{}]\n",
                e.id,
                e.name,
                e.display_url,
                e.rank,
                if e.external { ", other site" } else { "" },
                if e.download { ", download" } else { "" }
            ));
        }
        let hidden = room.exits_total.saturating_sub(room.exits.len());
        if hidden > 0 {
            s.push_str(&format!(
                " (+{hidden} more; \"look exits\" lists every exit)\n"
            ));
        }
    }
    if !room.objects.is_empty() {
        s.push_str("Objects:\n");
        for o in &room.objects {
            let name = if o.name.is_empty() {
                String::new()
            } else {
                format!(" \"{}\"", cut(&o.name, 80))
            };
            let extra = match &o.kind {
                ObjectKind::Table { rows } => format!(" ({rows} rows)"),
                _ => String::new(),
            };
            s.push_str(&format!(" {} {}{}{}\n", o.id, o.kind.label(), name, extra));
            if !o.text.is_empty() && matches!(o.kind, ObjectKind::Alert | ObjectKind::Dialog) {
                s.push_str(&format!("   {}\n", cut(&o.text, 200)));
            }
            for f in &o.fields {
                let mut tags = Vec::new();
                if f.credential {
                    tags.push("credential: value hidden; filling needs a grant".to_owned());
                } else if f.required {
                    tags.push("required".to_owned());
                }
                if let Some(c) = f.checked {
                    tags.push(if c {
                        "checked".to_owned()
                    } else {
                        "unchecked".to_owned()
                    });
                }
                let value = match (&f.value, f.credential) {
                    (Value::Text(t), false) if !t.is_empty() => format!(" = \"{}\"", cut(t, 60)),
                    (Value::Number(n), false) => format!(" = {n}"),
                    _ => String::new(),
                };
                let options = if f.options.is_empty() {
                    String::new()
                } else if f.options.len() <= 6 {
                    format!(" options [{}]", f.options.join(", "))
                } else {
                    format!(
                        " options [{} ... +{}]",
                        f.options[..6].join(", "),
                        f.options.len() - 6
                    )
                };
                s.push_str(&format!(
                    "   {} {} \"{}\"{}{}{}\n",
                    f.id,
                    f.role.as_str(),
                    cut(&f.name, 80),
                    value,
                    options,
                    if tags.is_empty() {
                        String::new()
                    } else {
                        format!(" [{}]", tags.join("; "))
                    }
                ));
            }
            if o.more_fields > 0 {
                s.push_str(&format!("   (+{} more fields)\n", o.more_fields));
            }
            for b in &o.buttons {
                s.push_str(&format!(
                    "   {} button \"{}\"{}\n",
                    b.id,
                    cut(&b.name, 80),
                    if b.submits { " [submits]" } else { "" }
                ));
            }
        }
        let hidden = room.objects_total.saturating_sub(room.objects.len());
        if hidden > 0 {
            s.push_str(&format!(" (+{hidden} more objects)\n"));
        }
    }
    if !room.text.is_empty() {
        s.push_str(&format!(
            "Text ({} of {} chars): {}\n",
            room.stats.text_chars, room.text_total, room.text
        ));
    }
    for n in &room.notes {
        s.push_str("Note: ");
        s.push_str(n);
        s.push('\n');
    }
    s
}

/// Look closer at one thing in the room.
pub fn describe(snap: &PageSnapshot, room: &Room, id: &str) -> Result<Detail, String> {
    if id == "exits" {
        return Ok(Detail::Exits(
            room.exits
                .iter()
                .map(|e| (e.id.clone(), e.name.clone(), e.display_url.clone(), e.rank))
                .collect(),
        ));
    }
    if id == "text" || id == "main" {
        return Ok(text_chunk(snap, room, 0, 4_000));
    }
    let Some(&node) = room.index.get(id) else {
        return Err(format!("unknown id `{id}`; ids look like e1 (exit), i1 (field), b1 (button), o1 (object), or \"exits\""));
    };
    let n = snap.node(node);
    let region = region_of(snap, node).label();
    if let Some(u) = &n.url {
        let context = snap
            .landmark_of(node)
            .map(|l| snap.text_under(l, 400))
            .unwrap_or_default();
        return Ok(Detail::Exit {
            id: id.to_owned(),
            name: n.label().to_owned(),
            url: u.clone(),
            region,
            context,
        });
    }
    if n.role.is_field() {
        return Ok(Detail::Field(field_of(
            snap,
            node,
            id.trim_start_matches('i').parse::<usize>().unwrap_or(0),
        )));
    }
    if n.role == Role::Button {
        return Ok(Detail::Button(Button {
            id: id.to_owned(),
            node,
            name: n.label().to_owned(),
            submits: snap.form_of(node).is_some(),
            backend: n.backend,
        }));
    }
    if let Some(o) = room.objects.iter().find(|o| o.node == node) {
        let mut full = o.clone();
        if full.kind == ObjectKind::Form {
            full.fields = snap
                .descendents(node)
                .into_iter()
                .filter(|d| *d != node && snap.node(*d).role.is_field())
                .enumerate()
                .map(|(k, d)| field_of(snap, d, k + 1))
                .collect();
            full.more_fields = 0;
        }
        return Ok(Detail::Object(Box::new(full)));
    }
    Err(format!("`{id}` has nothing to look closer at"))
}

/// A run of the page's main text, starting at `offset` characters.
pub fn text_chunk(snap: &PageSnapshot, room: &Room, offset: usize, len: usize) -> Detail {
    let root = snap
        .nodes
        .iter()
        .find(|n| n.role == Role::Main && n.frame == 0)
        .or_else(|| snap.root())
        .map(|n| n.id);
    let full = root
        .map(|r| snap.text_under(r, usize::MAX))
        .unwrap_or_default();
    let total = full.chars().count();
    let text: String = full.chars().skip(offset).take(len).collect();
    let _ = room;
    Detail::Text {
        offset,
        total,
        text,
    }
}

/// Render a detail as text.
pub fn render_detail(d: &Detail) -> String {
    match d {
        Detail::Exit {
            id,
            name,
            url,
            region,
            context,
        } => {
            let mut s = format!("{id} \"{name}\"\n target: {url}\n region: {region}\n");
            if !context.is_empty() {
                s.push_str(&format!(" context: {}\n", cut(context, 400)));
            }
            s
        }
        Detail::Object(o) => {
            let mut s = format!("{} {} \"{}\"\n", o.id, o.kind.label(), o.name);
            if !o.text.is_empty() {
                s.push_str(&format!(" text: {}\n", cut(&o.text, 400)));
            }
            for f in &o.fields {
                s.push_str(&format!(
                    " {} {} \"{}\"{}\n",
                    f.id,
                    f.role.as_str(),
                    f.name,
                    if f.credential { " [credential]" } else { "" }
                ));
                if !f.options.is_empty() {
                    s.push_str(&format!("   options: {}\n", f.options.join(", ")));
                }
            }
            for b in &o.buttons {
                s.push_str(&format!(" {} button \"{}\"\n", b.id, b.name));
            }
            s
        }
        Detail::Field(f) => {
            let mut s = format!(
                "{} {} \"{}\"{}\n",
                f.id,
                f.role.as_str(),
                f.name,
                if f.credential {
                    " [credential: filling needs a grant]"
                } else {
                    ""
                }
            );
            if !f.options.is_empty() {
                s.push_str(&format!(" options: {}\n", f.options.join(", ")));
            }
            s
        }
        Detail::Button(b) => format!(
            "{} button \"{}\"{}\n",
            b.id,
            b.name,
            if b.submits { " [submits]" } else { "" }
        ),
        Detail::Exits(all) => {
            let mut s = String::from("All exits:\n");
            for (id, name, url, rank) in all {
                s.push_str(&format!(" {id} \"{name}\" {url} [{rank}]\n"));
            }
            s
        }
        Detail::Text {
            offset,
            total,
            text,
        } => {
            format!(
                "Text {offset}..{} of {total}:\n{}\n",
                offset + text.chars().count(),
                text
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{FrameInfo, Node, Props};
    use std::collections::BTreeMap;

    fn snap() -> PageSnapshot {
        let node = |id: NodeId,
                    parent: Option<NodeId>,
                    role: Role,
                    name: &str,
                    url: Option<&str>,
                    extra: Props| Node {
            id,
            parent,
            children: vec![],
            frame: 0,
            role,
            name: name.to_owned(),
            description: String::new(),
            text: String::new(),
            value: Value::None,
            props: extra,
            url: url.map(str::to_owned),
            backend: Some(id + 1),
            credential: false,
        };
        let mut nodes = vec![
            node(
                0,
                None,
                Role::RootWebArea,
                "Example",
                None,
                Props::default(),
            ),
            node(
                1,
                Some(0),
                Role::Navigation,
                "Primary",
                None,
                Props::default(),
            ),
            node(
                2,
                Some(1),
                Role::Link,
                "Products",
                Some("https://example.org/products"),
                Props::default(),
            ),
            node(
                3,
                Some(1),
                Role::Link,
                "Sign in",
                Some("https://example.org/login"),
                Props::default(),
            ),
            node(4, Some(0), Role::Main, "", None, Props::default()),
            node(
                5,
                Some(4),
                Role::Heading,
                "Welcome",
                None,
                Props {
                    level: Some(1),
                    ..Default::default()
                },
            ),
            node(6, Some(4), Role::Paragraph, "", None, Props::default()),
            node(7, Some(4), Role::Form, "Sign in", None, Props::default()),
            node(
                8,
                Some(7),
                Role::TextBox,
                "Username",
                None,
                Props {
                    editable: true,
                    settable: true,
                    required: true,
                    ..Default::default()
                },
            ),
            node(
                9,
                Some(7),
                Role::TextBox,
                "Password",
                None,
                Props {
                    editable: true,
                    settable: true,
                    ..Default::default()
                },
            ),
            node(10, Some(7), Role::Button, "Sign in", None, Props::default()),
            node(
                11,
                Some(4),
                Role::Link,
                "Skip to content",
                Some("https://example.org/#main"),
                Props::default(),
            ),
        ];
        nodes[6].text = "Sign in to your account to manage orders and invoices.".into();
        nodes[9].credential = true;
        nodes[9].value = Value::Redacted;
        for i in 0..nodes.len() {
            if let Some(p) = nodes[i].parent {
                nodes[p as usize].children.push(i as NodeId);
            }
        }
        PageSnapshot {
            url: "https://example.org/".into(),
            title: "Example".into(),
            origin: "https://example.org".into(),
            frames: vec![FrameInfo {
                id: "f".into(),
                parent: None,
                trust: Trust::Main,
                origin: "https://example.org".into(),
                url: "https://example.org/".into(),
            }],
            nodes,
            facts: BTreeMap::new(),
            stats: crate::model::SnapshotStats::default(),
        }
    }

    #[test]
    fn room_ranks_exits_against_the_goal_and_marks_visited_ones() {
        let s = snap();
        let room = build(
            &s,
            Some("sign in to my account"),
            None,
            &RoomBudget::default(),
        );
        let names: Vec<&str> = room.exits.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["Sign in", "Skip to content", "Products"],
            "goal words should rank the sign-in link first"
        );
        assert_eq!(room.exits[0].rank, 1);
        let text = render(&room);
        assert!(
            text.contains(
                "i2 textbox \"Password\" [credential: value hidden; filling needs a grant]"
            ),
            "{text}"
        );
        assert!(text.contains("b1 button \"Sign in\" [submits]"), "{text}");
        assert!(
            text.contains("i1 textbox \"Username\" [required]"),
            "{text}"
        );
        assert!(
            text.contains("Text (") && text.contains("manage orders"),
            "{text}"
        );
        assert!(text.contains("Goal: sign in to my account"), "{text}");
        assert!(room.stats.est_tokens > 0);
        let ids: Vec<String> = room.index.keys().cloned().collect();
        assert!(
            ids.contains(&"e1".to_owned())
                && ids.contains(&"i1".to_owned())
                && ids.contains(&"b1".to_owned())
        );

        // Once the agent has been to the sign-in page, the exit to it sinks.
        let mut h = NavHistory::new(8);
        h.observe("https://example.org/login");
        let room = build(
            &s,
            Some("sign in to my account"),
            Some(&h),
            &RoomBudget::default(),
        );
        let names: Vec<&str> = room.exits.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["Skip to content", "Products", "Sign in"]);
        assert_eq!(room.exits[2].rank, 0);
    }

    #[test]
    fn room_without_goal_prefers_main_content_and_fits_the_budget() {
        let s = snap();
        let small = RoomBudget {
            max_exits: 1,
            max_text_chars: 20,
            ..RoomBudget::default()
        };
        let room = build(&s, None, None, &small);
        assert_eq!(room.exits.len(), 1);
        assert_eq!(room.exits_total, 3);
        let text = render(&room);
        assert!(
            text.contains("(+2 more; \"look exits\" lists every exit)"),
            "{text}"
        );
        assert!(room.text.chars().count() <= 23, "{}", room.text);
    }

    #[test]
    fn describe_gives_exits_context_and_lists_every_exit() {
        let s = snap();
        let room = build(&s, None, None, &RoomBudget::default());
        let d = describe(&s, &room, "e2").unwrap();
        let Detail::Exit { url, .. } = d else {
            panic!()
        };
        assert_eq!(url, "https://example.org/login");
        let d = describe(&s, &room, "exits").unwrap();
        let Detail::Exits(all) = d else { panic!() };
        assert_eq!(all.len(), 3);
        assert!(describe(&s, &room, "zz").is_err());
        let t = describe(&s, &room, "text").unwrap();
        assert!(render_detail(&t).contains("manage orders"));
    }
}
