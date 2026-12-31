//! A live page as a [`PageSource`] and a [`Transport`].

use crate::browser::Page;
use crate::rpc::CdpError;
use si_page::source::{PageSource, Scroll, SourceError, Transport};

/// A page in a real browser, driven over the DevTools Protocol.
pub struct CdpSource {
    /// The underlying page, for anything the traits do not cover
    /// (screenshots, raw recordings).
    pub page: Page,
}

impl CdpSource {
    /// Wrap a page and enable the domains a session needs.
    pub fn new(mut page: Page) -> Result<CdpSource, CdpError> {
        page.enable()?;
        Ok(CdpSource { page })
    }
}

/// Map a protocol error onto the page-model error type.
pub fn source_error(e: CdpError) -> SourceError {
    match e {
        CdpError::Transport(m) if m.starts_with("navigation") || m.contains("no page to go") => SourceError::Refused(m),
        CdpError::Timeout(m) => SourceError::Transport(format!("timeout: {m}")),
        other => SourceError::Transport(other.to_string()),
    }
}

impl PageSource for CdpSource {
    fn snapshot(&mut self) -> Result<si_page::PageSnapshot, SourceError> {
        let raw = self.page.capture().map_err(source_error)?;
        si_page::ingest::build(&raw).map_err(|e| SourceError::Transport(format!("ingest: {e}")))
    }
}

impl Transport for CdpSource {
    fn navigate(&mut self, url: &str) -> Result<(), SourceError> {
        self.page.navigate(url).map_err(source_error)
    }

    fn click(&mut self, backend: u32) -> Result<(), SourceError> {
        self.page.click(backend).map_err(|e| match e {
            CdpError::Chrome(code, ref m) if m.contains("No node with given id") || m.contains("not found") => SourceError::Stale(format!("node {backend} is gone ({code})")),
            other => source_error(other),
        })
    }

    fn fill(&mut self, backend: u32, text: &str) -> Result<(), SourceError> {
        self.page.fill(backend, text).map_err(|e| match e {
            CdpError::Chrome(code, ref m) if m.contains("No node with given id") || m.contains("not found") => SourceError::Stale(format!("node {backend} is gone ({code})")),
            other => source_error(other),
        })
    }

    fn select(&mut self, backend: u32, option: &str) -> Result<bool, SourceError> {
        self.page.select(backend, option).map_err(source_error)
    }

    fn press(&mut self, key: &str) -> Result<(), SourceError> {
        self.page.press(key).map_err(source_error)
    }

    fn scroll(&mut self, direction: Scroll, amount: u32) -> Result<(), SourceError> {
        self.page.scroll(direction, amount).map_err(source_error)
    }

    fn back(&mut self) -> Result<(), SourceError> {
        self.page.back().map_err(source_error)
    }

    fn forward(&mut self) -> Result<(), SourceError> {
        self.page.forward().map_err(source_error)
    }

    fn reload(&mut self) -> Result<(), SourceError> {
        self.page.reload().map_err(source_error)
    }

    fn text_of(&mut self, backend: u32, max_chars: usize) -> Result<String, SourceError> {
        self.page.text_of(backend, max_chars).map_err(source_error)
    }
}
