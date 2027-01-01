//! A live page as a [`PageSource`] and a [`Transport`].

use crate::browser::Page;
use crate::replay::ReplayTransport;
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
        CdpError::Transport(m) if m.starts_with("navigation") || m.contains("no page to go") => {
            SourceError::Refused(m)
        }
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
            CdpError::Chrome(code, ref m)
                if m.contains("No node with given id") || m.contains("not found") =>
            {
                SourceError::Stale(format!("node {backend} is gone ({code})"))
            }
            other => source_error(other),
        })
    }

    fn fill(&mut self, backend: u32, text: &str) -> Result<(), SourceError> {
        self.page.fill(backend, text).map_err(|e| match e {
            CdpError::Chrome(code, ref m)
                if m.contains("No node with given id") || m.contains("not found") =>
            {
                SourceError::Stale(format!("node {backend} is gone ({code})"))
            }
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

/// How to open a page: live in Chrome, or replayed from recordings.
#[derive(Clone, Debug, Default)]
pub struct TransportOptions {
    /// A recording to serve as the (only) page.
    pub recording: Option<std::path::PathBuf>,
    /// A directory of recordings; navigating to a recorded URL shows it.
    pub recordings_dir: Option<std::path::PathBuf>,
    /// Where to start, for a live browser or with a recordings directory.
    pub url: Option<String>,
    /// Chrome launch options for a live transport.
    pub launch: crate::browser::LaunchOptions,
}

/// A page in a real browser or in a set of recordings, behind one type.
pub enum AnyTransport {
    /// The browser process is kept alive here: dropping it would kill Chrome.
    Live {
        browser: crate::browser::Browser,
        source: CdpSource,
    },
    Replay(ReplayTransport),
}

impl AnyTransport {
    /// Open a page. Recordings win over a live browser when both are given.
    pub fn open(opts: &TransportOptions) -> Result<AnyTransport, String> {
        if let Some(path) = &opts.recording {
            let text =
                std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let mut replay = ReplayTransport::from_json_text(&text)?;
            if let Some(url) = &opts.url {
                si_page::source::Transport::navigate(&mut replay, url)
                    .map_err(|e| e.to_string())?;
            }
            return Ok(AnyTransport::Replay(replay));
        }
        if let Some(dir) = &opts.recordings_dir {
            let mut recordings = Vec::new();
            let mut names: Vec<_> = std::fs::read_dir(dir)
                .map_err(|e| format!("{}: {e}", dir.display()))?
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "json"))
                .collect();
            names.sort();
            for n in names {
                let text =
                    std::fs::read_to_string(&n).map_err(|e| format!("{}: {e}", n.display()))?;
                recordings.push(
                    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", n.display()))?,
                );
            }
            let mut replay = ReplayTransport::new(recordings)?;
            if let Some(url) = &opts.url {
                si_page::source::Transport::navigate(&mut replay, url)
                    .map_err(|e| e.to_string())?;
            }
            return Ok(AnyTransport::Replay(replay));
        }
        let mut browser =
            crate::browser::Browser::launch(&opts.launch).map_err(|e| e.to_string())?;
        let page = browser.new_page().map_err(|e| e.to_string())?;
        let mut source = CdpSource::new(page).map_err(|e| e.to_string())?;
        if let Some(url) = &opts.url {
            si_page::source::Transport::navigate(&mut source, url).map_err(|e| e.to_string())?;
        }
        Ok(AnyTransport::Live { browser, source })
    }
}

impl PageSource for AnyTransport {
    fn snapshot(&mut self) -> Result<si_page::PageSnapshot, SourceError> {
        match self {
            AnyTransport::Live { source, .. } => source.snapshot(),
            AnyTransport::Replay(r) => r.snapshot(),
        }
    }
}

impl Transport for AnyTransport {
    fn navigate(&mut self, url: &str) -> Result<(), SourceError> {
        match self {
            AnyTransport::Live { source, .. } => source.navigate(url),
            AnyTransport::Replay(r) => r.navigate(url),
        }
    }
    fn click(&mut self, backend: u32) -> Result<(), SourceError> {
        match self {
            AnyTransport::Live { source, .. } => source.click(backend),
            AnyTransport::Replay(r) => r.click(backend),
        }
    }
    fn fill(&mut self, backend: u32, text: &str) -> Result<(), SourceError> {
        match self {
            AnyTransport::Live { source, .. } => source.fill(backend, text),
            AnyTransport::Replay(r) => r.fill(backend, text),
        }
    }
    fn select(&mut self, backend: u32, option: &str) -> Result<bool, SourceError> {
        match self {
            AnyTransport::Live { source, .. } => source.select(backend, option),
            AnyTransport::Replay(r) => r.select(backend, option),
        }
    }
    fn press(&mut self, key: &str) -> Result<(), SourceError> {
        match self {
            AnyTransport::Live { source, .. } => source.press(key),
            AnyTransport::Replay(r) => r.press(key),
        }
    }
    fn scroll(&mut self, direction: Scroll, amount: u32) -> Result<(), SourceError> {
        match self {
            AnyTransport::Live { source, .. } => source.scroll(direction, amount),
            AnyTransport::Replay(r) => r.scroll(direction, amount),
        }
    }
    fn back(&mut self) -> Result<(), SourceError> {
        match self {
            AnyTransport::Live { source, .. } => source.back(),
            AnyTransport::Replay(r) => r.back(),
        }
    }
    fn forward(&mut self) -> Result<(), SourceError> {
        match self {
            AnyTransport::Live { source, .. } => source.forward(),
            AnyTransport::Replay(r) => r.forward(),
        }
    }
    fn reload(&mut self) -> Result<(), SourceError> {
        match self {
            AnyTransport::Live { source, .. } => source.reload(),
            AnyTransport::Replay(r) => r.reload(),
        }
    }
    fn text_of(&mut self, backend: u32, max_chars: usize) -> Result<String, SourceError> {
        match self {
            AnyTransport::Live { source, .. } => source.text_of(backend, max_chars),
            AnyTransport::Replay(r) => r.text_of(backend, max_chars),
        }
    }
}
