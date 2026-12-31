//! The seam between the page model and a browser.

use crate::model::PageSnapshot;

/// Why a page source could not produce a snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    /// The transport failed: connection lost, browser exited, timeout.
    Transport(String),
    /// The browser refused: unsupported URL scheme, blocked host.
    Refused(String),
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SourceError::Transport(m) => write!(f, "transport: {m}"),
            SourceError::Refused(m) => write!(f, "refused: {m}"),
        }
    }
}
impl std::error::Error for SourceError {}

/// Anything that can produce a snapshot of the page it is on.
///
/// Three implementations exist or are planned, and they must agree: a live
/// browser over the DevTools Protocol (`si-cdp`), a recording on disk
/// (`si-cdp::replay`), and the shared-memory arena the architecture's H3
/// hook writes (`si-arena`). The tests prove they do by building the same
/// room from each.
pub trait PageSource {
    fn snapshot(&mut self) -> Result<PageSnapshot, SourceError>;
}
