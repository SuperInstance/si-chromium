//! Recordings on disk as a [`PageSource`]: the same snapshot as a live
//! browser would give, without a browser.

use si_page::raw::RawPage;
use si_page::source::{PageSource, SourceError};
use si_page::PageSnapshot;

/// A recorded page.
pub struct RecordingSource {
    /// The recording in Chrome's shape, as [`RawPage::from_json`] reads it.
    pub recording: serde_json::Value,
    pub snapshot: PageSnapshot,
}

impl RecordingSource {
    /// Load a recording from a JSON file.
    pub fn load(path: &std::path::Path) -> Result<RecordingSource, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        RecordingSource::from_json_text(&text)
    }

    /// Parse a recording from JSON text.
    pub fn from_json_text(text: &str) -> Result<RecordingSource, String> {
        let recording: serde_json::Value =
            serde_json::from_str(text).map_err(|e| format!("recording is not JSON: {e}"))?;
        Self::from_json(recording)
    }

    /// Build from a recording value.
    pub fn from_json(recording: serde_json::Value) -> Result<RecordingSource, String> {
        let raw = RawPage::from_json(&recording).map_err(|e| e.to_string())?;
        let snapshot = si_page::ingest::build(&raw).map_err(|e| e.to_string())?;
        Ok(RecordingSource {
            recording,
            snapshot,
        })
    }
}

impl PageSource for RecordingSource {
    fn snapshot(&mut self) -> Result<PageSnapshot, SourceError> {
        Ok(self.snapshot.clone())
    }
}

/// A transport over recordings: clicking a link loads the recording of
/// its target, and everything else is recorded and answered as a browser
/// would. Lets a session run, and be tested, with no browser at all.
pub struct ReplayTransport {
    pages: std::collections::BTreeMap<String, si_page::PageSnapshot>,
    current: String,
    history: Vec<String>,
    /// `(action, detail)` in order: `("click", "5")`, `("fill", "6:hello")`...
    pub actions: Vec<(String, String)>,
    snapshot: si_page::PageSnapshot,
}

/// How a page is looked up: local files by their name (recordings made
/// on one machine replay on another, wherever the repository lives), web
/// pages by their full URL.
fn page_key(url: &str) -> String {
    let p = si_page::url::parse(url);
    if p.scheme == "file" {
        p.path.rsplit('/').next().unwrap_or("").to_owned()
    } else {
        si_page::nav::normalize(url)
    }
}

impl ReplayTransport {
    /// Build from one recording's JSON text.
    pub fn from_json_text(text: &str) -> Result<ReplayTransport, String> {
        ReplayTransport::new(vec![
            serde_json::from_str(text).map_err(|e| format!("recording is not JSON: {e}"))?
        ])
    }

    /// Build from recordings; the first one is the page the transport is on.
    pub fn new(recordings: Vec<serde_json::Value>) -> Result<ReplayTransport, String> {
        let mut pages = std::collections::BTreeMap::new();
        let mut order: Vec<String> = Vec::new();
        for r in recordings {
            let src = RecordingSource::from_json(r)?;
            let url = src.snapshot.url.clone();
            pages.insert(page_key(&url), src.snapshot);
            order.push(url);
        }
        let current = order.first().cloned().ok_or("no recordings")?;
        let snapshot = pages
            .get(&page_key(&current))
            .cloned()
            .ok_or("no recordings")?;
        Ok(ReplayTransport {
            pages,
            history: vec![current.clone()],
            current,
            actions: Vec::new(),
            snapshot,
        })
    }

    fn blank(url: &str) -> si_page::PageSnapshot {
        let origin = si_page::url::parse(url).origin();
        si_page::PageSnapshot {
            url: url.to_owned(),
            title: url.to_owned(),
            origin,
            frames: vec![si_page::FrameInfo {
                id: "f0".into(),
                parent: None,
                trust: si_page::Trust::Main,
                origin: String::new(),
                url: url.to_owned(),
            }],
            nodes: vec![si_page::Node {
                id: 0,
                parent: None,
                children: vec![],
                frame: 0,
                role: si_page::Role::RootWebArea,
                name: url.to_owned(),
                description: String::new(),
                text: String::new(),
                value: si_page::Value::None,
                props: Default::default(),
                url: Some(url.to_owned()),
                backend: None,
                credential: false,
            }],
            facts: Default::default(),
            stats: Default::default(),
        }
    }

    fn load(&mut self, url: &str) {
        self.current = url.to_owned();
        self.history.push(url.to_owned());
        self.snapshot = match self.pages.get(&page_key(url)) {
            Some(s) => s.clone(),
            None => Self::blank(url),
        };
    }

    fn node(&self, backend: u32) -> Option<&si_page::Node> {
        self.snapshot
            .nodes
            .iter()
            .find(|n| n.backend == Some(backend))
    }
}

impl PageSource for ReplayTransport {
    fn snapshot(&mut self) -> Result<si_page::PageSnapshot, SourceError> {
        Ok(self.snapshot.clone())
    }
}

impl si_page::source::Transport for ReplayTransport {
    fn navigate(&mut self, url: &str) -> Result<(), SourceError> {
        if url.starts_with("about:") {
            return Err(SourceError::Refused("unsupported page".into()));
        }
        self.load(url);
        Ok(())
    }

    fn click(&mut self, backend: u32) -> Result<(), SourceError> {
        let Some(node) = self.node(backend) else {
            return Err(SourceError::Stale(format!("node {backend} is gone")));
        };
        let target = node.url.clone();
        self.actions.push(("click".into(), backend.to_string()));
        if let Some(url) = target {
            self.load(&url);
        }
        Ok(())
    }

    fn fill(&mut self, backend: u32, text: &str) -> Result<(), SourceError> {
        if self.node(backend).is_none() {
            return Err(SourceError::Stale(format!("node {backend} is gone")));
        }
        self.actions
            .push(("fill".into(), format!("{backend}:{text}")));
        Ok(())
    }

    fn select(&mut self, backend: u32, option: &str) -> Result<bool, SourceError> {
        let Some(node) = self.node(backend) else {
            return Err(SourceError::Stale(format!("node {backend} is gone")));
        };
        let mut options = Vec::new();
        for &child in &node.children {
            for &grand in &self.snapshot.node(child).children {
                options.push(self.snapshot.node(grand).name.clone());
            }
        }
        let ok = options.iter().any(|o| o.eq_ignore_ascii_case(option));
        if ok {
            self.actions
                .push(("select".into(), format!("{backend}:{option}")));
        }
        Ok(ok)
    }

    fn press(&mut self, key: &str) -> Result<(), SourceError> {
        self.actions.push(("press".into(), key.to_owned()));
        Ok(())
    }

    fn scroll(
        &mut self,
        direction: si_page::source::Scroll,
        amount: u32,
    ) -> Result<(), SourceError> {
        self.actions
            .push(("scroll".into(), format!("{direction:?}:{amount}")));
        Ok(())
    }

    fn back(&mut self) -> Result<(), SourceError> {
        if self.history.len() < 2 {
            return Err(SourceError::Refused("no page to go back to".into()));
        }
        self.history.pop();
        let previous = self.history.last().cloned().unwrap_or_default();
        self.current = previous.clone();
        self.snapshot = match self.pages.get(&page_key(&previous)) {
            Some(s) => s.clone(),
            None => Self::blank(&previous),
        };
        Ok(())
    }

    fn forward(&mut self) -> Result<(), SourceError> {
        Err(SourceError::Refused("no page to go forward to".into()))
    }

    fn reload(&mut self) -> Result<(), SourceError> {
        Ok(())
    }

    fn text_of(&mut self, backend: u32, max_chars: usize) -> Result<String, SourceError> {
        Ok(self
            .node(backend)
            .map(|n| n.label().chars().take(max_chars).collect())
            .unwrap_or_default())
    }
}
