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
        let recording: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("recording is not JSON: {e}"))?;
        Self::from_json(recording)
    }

    /// Build from a recording value.
    pub fn from_json(recording: serde_json::Value) -> Result<RecordingSource, String> {
        let raw = RawPage::from_json(&recording).map_err(|e| e.to_string())?;
        let snapshot = si_page::ingest::build(&raw).map_err(|e| e.to_string())?;
        Ok(RecordingSource { recording, snapshot })
    }
}

impl PageSource for RecordingSource {
    fn snapshot(&mut self) -> Result<PageSnapshot, SourceError> {
        Ok(self.snapshot.clone())
    }
}
