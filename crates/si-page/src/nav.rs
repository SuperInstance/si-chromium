//! Where the agent has been: visited documents, URL patterns and the
//! loops they reveal.
//!
//! An agent that follows "next" forever, or bounces between a login page
//! and a form it cannot complete, is stuck in a cycle. The browser does not
//! know that; this does. In the architecture's vocabulary a cycle in the
//! navigation graph is a non-trivial fundamental group; here it is a URL
//! seen before, or a URL *pattern* seen too many times.

use crate::url::{self, ParsedUrl};
use std::collections::{BTreeMap, VecDeque};

/// A document, without its fragment and with its query sorted, so that
/// `#section` jumps and reordered parameters do not count as new pages.
pub fn normalize(url: &str) -> String {
    let mut p: ParsedUrl = url::parse(url);
    p.fragment.clear();
    p.query.sort();
    p.to_string()
}

/// The shape of a URL: numbers become `N`, long hex runs become `X`, query
/// values are dropped. `/issues/12` and `/issues/341` share a pattern;
/// `/settings` does not.
pub fn pattern(url: &str) -> String {
    let p = url::parse(url);
    let mut path = String::new();
    for seg in p.path.split('/') {
        if seg.is_empty() {
            continue;
        }
        path.push('/');
        if seg.chars().all(|c| c.is_ascii_digit()) {
            path.push('N');
        } else if seg.len() >= 8 && seg.chars().all(|c| c.is_ascii_hexdigit()) {
            path.push('X');
        } else {
            path.push_str(&seg.to_ascii_lowercase());
        }
    }
    let keys: Vec<String> = p
        .query
        .iter()
        .map(|(k, _)| k.to_ascii_lowercase())
        .collect();
    let mut keys = keys;
    keys.sort();
    keys.dedup();
    if p.scheme == "data" || p.scheme == "about" {
        return format!(
            "{}:{}",
            p.scheme,
            if p.scheme == "about" {
                p.path.as_str()
            } else {
                ""
            }
        );
    }
    if keys.is_empty() {
        format!("{}{}", p.origin(), path)
    } else {
        format!("{}{}?{}", p.origin(), path, keys.join("&"))
    }
}

/// What is known about the document the agent just arrived at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Visit {
    /// Arrivals at this exact document, including this one.
    pub times: u32,
    /// Arrivals at any document with this URL pattern.
    pub pattern_times: u32,
    /// Steps since the last arrival at this exact document.
    pub steps_since_last: Option<u32>,
    /// True when the agent is back at a document it had already left:
    /// the second or later arrival.
    pub is_revisit: bool,
    /// True when the document has been seen at all (including this
    /// arrival): an exit to it leads somewhere the agent has been.
    pub visited: bool,
}

/// The navigation history of one session.
#[derive(Clone, Debug, Default)]
pub struct NavHistory {
    visited: BTreeMap<String, u32>,
    patterns: BTreeMap<String, u32>,
    trail: VecDeque<String>,
    step: u32,
    last_seen: BTreeMap<String, u32>,
    capacity: usize,
}

impl NavHistory {
    /// A history that remembers the last `capacity` documents in its trail.
    pub fn new(capacity: usize) -> NavHistory {
        NavHistory {
            capacity: capacity.max(1),
            ..NavHistory::default()
        }
    }

    /// The number of documents observed.
    pub fn step(&self) -> u32 {
        self.step
    }

    /// Record an arrival at `url`.
    pub fn observe(&mut self, url: &str) -> Visit {
        let key = normalize(url);
        let pat = pattern(url);
        self.step += 1;
        let times = self.visited.entry(key.clone()).or_insert(0);
        *times += 1;
        let times = *times;
        let pattern_times = self.patterns.entry(pat).or_insert(0);
        *pattern_times += 1;
        let pattern_times = *pattern_times;
        let steps_since_last = self.last_seen.get(&key).map(|last| self.step - last);
        self.last_seen.insert(key.clone(), self.step);
        self.trail.push_back(key);
        while self.trail.len() > self.capacity {
            let _ = self.trail.pop_front();
        }
        Visit {
            times,
            pattern_times,
            steps_since_last,
            is_revisit: times > 1,
            visited: times >= 1,
        }
    }

    /// What is known about `url` without recording an arrival.
    pub fn lookup(&self, url: &str) -> Visit {
        let key = normalize(url);
        Visit {
            times: self.visited.get(&key).copied().unwrap_or(0),
            pattern_times: self.patterns.get(&pattern(url)).copied().unwrap_or(0),
            steps_since_last: self.last_seen.get(&key).map(|last| self.step - last),
            is_revisit: self.visited.get(&key).copied().unwrap_or(0) > 1,
            visited: self.visited.contains_key(&key),
        }
    }

    /// The most recent documents, oldest first.
    pub fn trail(&self) -> Vec<String> {
        self.trail.iter().cloned().collect()
    }

    /// Whether the last `window` arrivals contain a repetition: the
    /// shortest cycle in the trail, if any.
    pub fn cycle(&self, window: usize) -> Option<usize> {
        let t: Vec<&String> = self.trail.iter().collect();
        let window = window.min(t.len());
        for len in 1..=window / 2 {
            let n = t.len();
            if n >= len * 2 && t[n - len..] == t[n - 2 * len..n - len] {
                return Some(len);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_ignores_fragments_and_query_order() {
        assert_eq!(
            normalize("https://x.org/a?b=2&a=1#top"),
            "https://x.org/a?a=1&b=2"
        );
        assert_eq!(normalize("https://x.org/a"), "https://x.org/a");
    }

    #[test]
    fn pattern_collapses_ids_and_hex_and_query_values() {
        assert_eq!(pattern("https://x.org/issues/12"), "https://x.org/issues/N");
        assert_eq!(
            pattern("https://x.org/issues/341?state=open"),
            "https://x.org/issues/N?state"
        );
        assert_eq!(
            pattern("https://x.org/commit/0123456789abcdef"),
            "https://x.org/commit/X"
        );
        assert_ne!(
            pattern("https://x.org/settings"),
            pattern("https://x.org/issues/1")
        );
    }

    #[test]
    fn history_reports_revisits_and_patterns() {
        let mut h = NavHistory::new(8);
        let v = h.observe("https://x.org/issues/1");
        assert_eq!((v.times, v.pattern_times, v.is_revisit), (1, 1, false));
        h.observe("https://x.org/issues/2");
        h.observe("https://x.org/issues/3");
        let v = h.observe("https://x.org/issues/1#top");
        assert!(v.is_revisit);
        assert_eq!(v.times, 2);
        assert_eq!(v.pattern_times, 4);
        assert_eq!(v.steps_since_last, Some(3));
    }

    #[test]
    fn cycle_detection_finds_shortest_repetition() {
        let mut h = NavHistory::new(8);
        for u in ["a", "b", "c", "a", "b", "c"] {
            h.observe(u);
        }
        assert_eq!(h.cycle(6), Some(3));
        let mut h = NavHistory::new(8);
        for u in ["login", "reset", "login", "reset"] {
            h.observe(u);
        }
        assert_eq!(h.cycle(6), Some(2));
        let mut h = NavHistory::new(8);
        for u in ["a", "b", "c", "d"] {
            h.observe(u);
        }
        assert_eq!(h.cycle(6), None);
    }
}
