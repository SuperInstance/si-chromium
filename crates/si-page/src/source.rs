//! The seam between the page model and a browser: what a transport can do.

use crate::model::PageSnapshot;

/// Why a page source or transport failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    /// The transport failed: connection lost, browser exited, timeout.
    Transport(String),
    /// The browser refused: unsupported URL scheme, blocked host.
    Refused(String),
    /// The page has no node with that backend id any more.
    Stale(String),
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SourceError::Transport(m) => write!(f, "transport: {m}"),
            SourceError::Refused(m) => write!(f, "refused: {m}"),
            SourceError::Stale(m) => write!(f, "stale: {m}"),
        }
    }
}
impl std::error::Error for SourceError {}

/// Anything that can produce a snapshot of the page it is on.
///
/// Implementations must agree: a live browser over the DevTools Protocol
/// (`si-cdp`), a recording on disk (`si-cdp::replay`), a mock browser for
/// tests (`si-cdp::mock`), and the shared-memory arena the architecture's
/// H3 hook writes (`si-arena`). The tests prove they do by building the
/// same room from each.
pub trait PageSource {
    fn snapshot(&mut self) -> Result<PageSnapshot, SourceError>;
}

/// Scroll direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scroll {
    Up,
    Down,
    Left,
    Right,
}

/// The actions a browser can perform, addressed by backend node id.
///
/// Deliberately small. There is no "run arbitrary JavaScript" and no
/// "download": everything an agent can do to a page goes through one of
/// these, so the capability gate in `si-browser` can classify every action.
pub trait Transport {
    fn navigate(&mut self, url: &str) -> Result<(), SourceError>;
    fn click(&mut self, backend: u32) -> Result<(), SourceError>;
    fn fill(&mut self, backend: u32, text: &str) -> Result<(), SourceError>;
    /// Choose an option by its visible text. Returns `false` when no
    /// option matched.
    fn select(&mut self, backend: u32, option: &str) -> Result<bool, SourceError>;
    /// Press one key: `Enter`, `Escape`, `Tab`, `ArrowDown`, `Backspace`,
    /// `Space`, or a single character.
    fn press(&mut self, key: &str) -> Result<(), SourceError>;
    fn scroll(&mut self, direction: Scroll, amount: u32) -> Result<(), SourceError>;
    fn back(&mut self) -> Result<(), SourceError>;
    fn forward(&mut self) -> Result<(), SourceError>;
    fn reload(&mut self) -> Result<(), SourceError>;
    /// The visible text of one node, up to `max_chars`.
    fn text_of(&mut self, backend: u32, max_chars: usize) -> Result<String, SourceError>;
}
