//! The verb grammar: everything an agent can ask the session to do.
//!
//! The grammar is deliberately small and unambiguous, so that a small
//! model can produce it and the capability gate can classify it:
//!
//! ```text
//! look [id] | go <exit> | goto <url> | click <id> | fill <field> "value"
//! | select <field> "option" | press <key> | scroll <up|down> [px]
//! | back | forward | reload | read <offset> | done <summary>
//! ```
//!
//! [`Class`] is what the gate decides on. A verb's class depends on what
//! it targets: clicking a link navigates, clicking a form's button
//! commits, filling a password field handles a credential.

use si_page::model::{PageSnapshot, Role};
use si_page::room::Room;
use si_page::source::Scroll;

/// A parsed verb.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verb {
    Look { target: Option<String> },
    Go { exit: String },
    Goto { url: String },
    Click { target: String },
    Fill { target: String, value: String },
    Select { target: String, option: String },
    Press { key: String },
    Scroll { direction: Scroll, amount: u32 },
    Back,
    Forward,
    Reload,
    Read { offset: usize },
    Done { summary: String },
}

/// The text was not a verb.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerbError(pub String);

impl std::fmt::Display for VerbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for VerbError {}

/// The kind of thing a verb does, which decides whether it needs a grant.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    /// Reading the page: always allowed.
    Read,
    /// Moving to another document: checked against the host policy.
    Navigate,
    /// Typing into an ordinary field, pressing keys, clicking a control
    /// that does not submit anything.
    Interact,
    /// Typing into a credential field.
    Credential,
    /// Submitting a form, or clicking a control whose name says it changes
    /// something: "Delete", "Buy", "Send"...
    Commit,
    /// Following a link that downloads a file.
    Download,
}

impl Class {
    pub fn as_str(self) -> &'static str {
        match self {
            Class::Read => "read",
            Class::Navigate => "navigate",
            Class::Interact => "interact",
            Class::Credential => "credential",
            Class::Commit => "commit",
            Class::Download => "download",
        }
    }

    pub fn parse(s: &str) -> Option<Class> {
        Some(match s {
            "read" => Class::Read,
            "navigate" => Class::Navigate,
            "interact" => Class::Interact,
            "credential" => Class::Credential,
            "commit" => Class::Commit,
            "download" => Class::Download,
            _ => return None,
        })
    }
}

/// Words in a control's name that mean "this changes something".
const COMMIT_WORDS: &[&str] = &[
    "delete",
    "remove",
    "purchase",
    "buy",
    "pay",
    "checkout",
    "send",
    "confirm",
    "submit",
    "transfer",
    "withdraw",
    "sign in",
    "sign up",
    "log in",
    "register",
    "agree",
    "accept",
    "place order",
    "book",
    "unsubscribe",
    "cancel",
    "close account",
    "block",
    "report",
    "revoke",
    "approve",
    "deploy",
    "merge",
    "publish",
    "post",
    "reply",
    "save",
    "update",
    "apply",
    "donate",
    "bid",
    "sell",
    "rename",
    "archive",
];

/// Whether a control's name says it commits something.
pub fn is_commit_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    COMMIT_WORDS.iter().any(|w| n.contains(w))
}

/// Which field the agent last touched, for classifying `press Enter`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Focus {
    /// The last field acted on sits inside a form, so Enter would submit it.
    pub field_in_form: bool,
    /// The last field acted on was a credential field.
    pub credential: bool,
}

impl Verb {
    /// Parse one line. The verb word is case-insensitive; a value or
    /// option may be quoted, and an unquoted one runs to the end of the
    /// line.
    pub fn parse(text: &str) -> Result<Verb, VerbError> {
        let text = text.trim();
        let text = text.strip_prefix("```").map(|_| text).unwrap_or(text);
        let (word, rest) = match text.find(char::is_whitespace) {
            Some(i) => (&text[..i], text[i..].trim()),
            None => (text, ""),
        };
        let lower = word.to_ascii_lowercase();
        let id = || -> Result<String, VerbError> {
            let id = rest.split_whitespace().next().unwrap_or_default();
            if id.is_empty() {
                Err(VerbError(format!("`{lower}` needs an id")))
            } else {
                Ok(id.to_owned())
            }
        };
        let unquote = |s: &str| -> String {
            let s = s.trim();
            if s.len() >= 2
                && ((s.starts_with('"') && s.ends_with('"'))
                    || (s.starts_with('\'') && s.ends_with('\'')))
            {
                s[1..s.len() - 1].to_owned()
            } else {
                s.to_owned()
            }
        };
        match lower.as_str() {
            "look" | "l" => Ok(Verb::Look { target: if rest.is_empty() { None } else { Some(unquote(rest)) } }),
            "go" => Ok(Verb::Go { exit: id()? }),
            "goto" | "open" => {
                if rest.is_empty() {
                    return Err(VerbError("`goto` needs a URL".into()));
                }
                Ok(Verb::Goto { url: unquote(rest) })
            }
            "click" | "press_button" => Ok(Verb::Click { target: id()? }),
            "fill" | "type" => {
                let mut parts = rest.splitn(2, char::is_whitespace);
                let target = parts.next().unwrap_or_default().to_owned();
                let value = unquote(parts.next().unwrap_or_default());
                if target.is_empty() {
                    return Err(VerbError("`fill` needs a field id and a value".into()));
                }
                Ok(Verb::Fill { target, value })
            }
            "select" | "choose" => {
                let mut parts = rest.splitn(2, char::is_whitespace);
                let target = parts.next().unwrap_or_default().to_owned();
                let option = unquote(parts.next().unwrap_or_default());
                if target.is_empty() || option.is_empty() {
                    return Err(VerbError("`select` needs a field id and an option".into()));
                }
                Ok(Verb::Select { target, option })
            }
            "press" | "key" => {
                if rest.is_empty() {
                    return Err(VerbError("`press` needs a key".into()));
                }
                Ok(Verb::Press { key: unquote(rest) })
            }
            "scroll" => {
                let mut parts = rest.split_whitespace();
                let dir = parts.next().unwrap_or("down").to_ascii_lowercase();
                let amount: u32 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(600);
                let direction = match dir.as_str() {
                    "up" | "u" => Scroll::Up,
                    "down" | "d" => Scroll::Down,
                    "left" => Scroll::Left,
                    "right" => Scroll::Right,
                    other => return Err(VerbError(format!("scroll direction must be up, down, left or right, not {other}"))),
                };
                Ok(Verb::Scroll { direction, amount })
            }
            "back" => Ok(Verb::Back),
            "forward" => Ok(Verb::Forward),
            "reload" | "refresh" => Ok(Verb::Reload),
            "read" => {
                let offset: usize = if rest.is_empty() { 0 } else { rest.trim().parse().map_err(|_| VerbError("`read` takes a character offset".into()))? };
                Ok(Verb::Read { offset })
            }
            "done" | "finish" | "stop" => Ok(Verb::Done { summary: unquote(rest) }),
            "" => Err(VerbError("empty line".into())),
            other => Err(VerbError(format!("unknown verb `{other}`; verbs are look, go, goto, click, fill, select, press, scroll, back, forward, reload, read, done"))),
        }
    }

    /// The first line of `text` that parses as a verb, ignoring code
    /// fences and prose around it.
    pub fn parse_first(text: &str) -> Result<Verb, VerbError> {
        let mut last = VerbError("no verb in the text".into());
        for line in text.lines() {
            let line = line
                .trim()
                .trim_start_matches('`')
                .trim_end_matches('`')
                .trim();
            if line.is_empty() {
                continue;
            }
            match Verb::parse(line) {
                Ok(v) => return Ok(v),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    pub fn name(&self) -> &'static str {
        match self {
            Verb::Look { .. } => "look",
            Verb::Go { .. } => "go",
            Verb::Goto { .. } => "goto",
            Verb::Click { .. } => "click",
            Verb::Fill { .. } => "fill",
            Verb::Select { .. } => "select",
            Verb::Press { .. } => "press",
            Verb::Scroll { .. } => "scroll",
            Verb::Back => "back",
            Verb::Forward => "forward",
            Verb::Reload => "reload",
            Verb::Read { .. } => "read",
            Verb::Done { .. } => "done",
        }
    }

    /// The verb as text. `redact_value` replaces a fill's value by its
    /// length, for the audit log when the field is a credential.
    pub fn to_text(&self, redact_value: bool) -> String {
        match self {
            Verb::Look { target: None } => "look".to_owned(),
            Verb::Look { target: Some(t) } => format!("look {t}"),
            Verb::Go { exit } => format!("go {exit}"),
            Verb::Goto { url } => format!("goto {url}"),
            Verb::Click { target } => format!("click {target}"),
            Verb::Fill { target, value } => {
                if redact_value {
                    format!("fill {target} [redacted, {} chars]", value.chars().count())
                } else {
                    format!("fill {target} {}", quote_if_needed(value))
                }
            }
            Verb::Select { target, option } => {
                format!("select {target} {}", quote_if_needed(option))
            }
            Verb::Press { key } => format!("press {key}"),
            Verb::Scroll { direction, amount } => {
                let d = match direction {
                    Scroll::Up => "up",
                    Scroll::Down => "down",
                    Scroll::Left => "left",
                    Scroll::Right => "right",
                };
                format!("scroll {d} {amount}")
            }
            Verb::Back => "back".to_owned(),
            Verb::Forward => "forward".to_owned(),
            Verb::Reload => "reload".to_owned(),
            Verb::Read { offset } => format!("read {offset}"),
            Verb::Done { summary } if summary.is_empty() => "done".to_owned(),
            Verb::Done { summary } => format!("done {}", quote_if_needed(summary)),
        }
    }

    /// The room id this verb acts on, if any.
    pub fn target(&self) -> Option<&str> {
        match self {
            Verb::Look { target } => target.as_deref(),
            Verb::Go { exit } => Some(exit.as_str()),
            Verb::Click { target } | Verb::Fill { target, .. } | Verb::Select { target, .. } => {
                Some(target.as_str())
            }
            _ => None,
        }
    }
}

fn quote_if_needed(s: &str) -> String {
    if s.is_empty() || s.chars().any(char::is_whitespace) {
        format!("\"{}\"", s.replace('"', "\\\""))
    } else {
        s.to_owned()
    }
}

/// What a verb would do, given the page it would do it on.
///
/// Returns the class and, for navigations, the URL they would go to.
pub fn classify(
    verb: &Verb,
    snap: &PageSnapshot,
    room: &Room,
    focus: &Focus,
) -> (Class, Option<String>) {
    let node_of = |id: &str| room.index.get(id).copied();
    let credential_of = |id: &str| {
        node_of(id)
            .map(|n| snap.node(n).credential)
            .unwrap_or(false)
    };
    let _role_of = |id: &str| node_of(id).map(|n| snap.node(n).role.clone());
    let first_party = |id: &str| {
        node_of(id)
            .map(|n| snap.frame(snap.node(n).frame).trust.is_first_party())
            .unwrap_or(true)
    };
    match verb {
        Verb::Look { .. } | Verb::Read { .. } => (Class::Read, None),
        Verb::Back | Verb::Forward | Verb::Reload | Verb::Scroll { .. } => (Class::Navigate, None),
        Verb::Goto { url } => (Class::Navigate, Some(url.clone())),
        Verb::Go { exit } => (
            Class::Navigate,
            node_of(exit).and_then(|n| snap.node(n).url.clone()),
        ),
        Verb::Click { target } => {
            let Some(node) = node_of(target) else {
                return (Class::Interact, None);
            };
            let n = snap.node(node);
            let download = n
                .backend
                .and_then(|b| snap.facts.get(&b))
                .is_some_and(|f| f.download);
            if download {
                return (Class::Download, n.url.clone());
            }
            if n.role == Role::Link {
                return (Class::Navigate, n.url.clone());
            }
            if n.role == Role::Button {
                let submits = snap.form_of(node).is_some();
                if submits
                    || is_commit_name(n.label())
                    || !snap.frame(n.frame).trust.is_first_party()
                {
                    return (Class::Commit, None);
                }
            }
            if n.role.is_field() {
                return (
                    if snap.frame(n.frame).trust.is_first_party() {
                        Class::Interact
                    } else {
                        Class::Commit
                    },
                    None,
                );
            }
            if is_commit_name(n.label()) {
                return (Class::Commit, None);
            }
            (Class::Interact, None)
        }
        // acting inside a third-party or sandboxed frame is gated even when
        // the action looks harmless: the frame's DOM facts are not readable,
        // so a credential there cannot be recognised as one
        Verb::Fill { target, .. } if !first_party(target) => (Class::Commit, None),
        Verb::Fill { target, .. } => (
            if credential_of(target) {
                Class::Credential
            } else {
                Class::Interact
            },
            None,
        ),
        Verb::Select { target, .. } if !first_party(target) => (Class::Commit, None),
        Verb::Select { .. } => (Class::Interact, None),
        Verb::Press { key } => {
            if key == "Enter" && focus.field_in_form {
                (Class::Commit, None)
            } else {
                (Class::Interact, None)
            }
        }
        Verb::Done { .. } => (Class::Read, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_verb_and_tolerates_quotes_and_case() {
        assert_eq!(Verb::parse("look").unwrap(), Verb::Look { target: None });
        assert_eq!(
            Verb::parse("LOOK e3").unwrap(),
            Verb::Look {
                target: Some("e3".into())
            }
        );
        assert_eq!(
            Verb::parse("go e1").unwrap(),
            Verb::Go { exit: "e1".into() }
        );
        assert_eq!(
            Verb::parse("goto https://x.org/a?b=1").unwrap(),
            Verb::Goto {
                url: "https://x.org/a?b=1".into()
            }
        );
        assert_eq!(
            Verb::parse("fill i1 hello world").unwrap(),
            Verb::Fill {
                target: "i1".into(),
                value: "hello world".into()
            }
        );
        assert_eq!(
            Verb::parse(r#"fill i1 "Ada Lovelace""#).unwrap(),
            Verb::Fill {
                target: "i1".into(),
                value: "Ada Lovelace".into()
            }
        );
        assert_eq!(
            Verb::parse(r#"select i4 "Europe""#).unwrap(),
            Verb::Select {
                target: "i4".into(),
                option: "Europe".into()
            }
        );
        assert_eq!(
            Verb::parse("press Enter").unwrap(),
            Verb::Press {
                key: "Enter".into()
            }
        );
        assert_eq!(
            Verb::parse("scroll").unwrap(),
            Verb::Scroll {
                direction: Scroll::Down,
                amount: 600
            }
        );
        assert_eq!(
            Verb::parse("scroll up 300").unwrap(),
            Verb::Scroll {
                direction: Scroll::Up,
                amount: 300
            }
        );
        assert_eq!(Verb::parse("back").unwrap(), Verb::Back);
        assert_eq!(
            Verb::parse("read 1000").unwrap(),
            Verb::Read { offset: 1000 }
        );
        assert_eq!(
            Verb::parse("done signed in").unwrap(),
            Verb::Done {
                summary: "signed in".to_owned()
            }
        );
        assert!(Verb::parse("go").is_err());
        assert!(Verb::parse("explode").is_err());
        assert!(Verb::parse("read lots").is_err());
    }

    #[test]
    fn finds_the_verb_in_a_chatty_answer() {
        let answer =
            "I'll open the documentation link.\n```\ngo e4\n```\nThat should show the docs.";
        assert_eq!(
            Verb::parse_first(answer).unwrap(),
            Verb::Go { exit: "e4".into() }
        );
        assert!(Verb::parse_first("no verbs here").is_err());
    }

    #[test]
    fn text_round_trips_and_redacts() {
        let v = Verb::parse(r#"fill i1 "Ada Lovelace""#).unwrap();
        assert_eq!(v.to_text(false), r#"fill i1 "Ada Lovelace""#);
        assert_eq!(Verb::parse(&v.to_text(false)).unwrap(), v);
        assert_eq!(v.to_text(true), "fill i1 [redacted, 12 chars]");
        assert_eq!(Verb::Back.to_text(false), "back");
    }

    #[test]
    fn commit_names() {
        assert!(is_commit_name("Delete account"));
        assert!(is_commit_name("Place order"));
        assert!(!is_commit_name("Show more"));
        assert!(!is_commit_name("Next page"));
    }
}
