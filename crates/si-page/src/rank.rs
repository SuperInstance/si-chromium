//! Scoring: does this exit, field or block of text have anything to do
//! with what the agent is trying to do?
//!
//! The room is *task-conditioned*. Without a goal every link looks alike
//! and a page with 400 links must either be truncated blindly or shown in
//! full; with a goal, the handful of exits whose words overlap the goal
//! float to the top and the rest can be summarized away.

/// Words that carry no information about a goal.
pub const STOPWORDS: &[&str] = &[
    "a", "an", "the", "and", "or", "but", "if", "then", "else", "for", "to", "of", "in", "on",
    "at", "by", "with", "from", "into", "onto", "about", "as", "is", "are", "be", "been", "it",
    "its", "this", "that", "these", "those", "my", "me", "i", "we", "our", "you", "your", "he",
    "she", "they", "them", "do", "does", "did", "not", "no", "so", "up", "out", "over", "under",
    "again", "more", "most", "some", "any", "all", "can", "will", "just", "now", "than", "too",
    "very", "s", "t",
];

/// Lower-case words of `s`: letters and digits, apostrophes dropped.
pub fn tokenize(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    for ch in s.chars() {
        if ch.is_alphanumeric() || ch == '\'' {
            if ch != '\'' {
                word.extend(ch.to_lowercase());
            }
        } else if !word.is_empty() {
            push_word(&mut out, &word);
            word.clear();
        }
    }
    if !word.is_empty() {
        push_word(&mut out, &word);
    }
    out
}

fn push_word(out: &mut Vec<String>, word: &str) {
    if word.chars().count() == 1 && !word.chars().all(|c| c.is_ascii_digit()) {
        return;
    }
    if STOPWORDS.contains(&word) {
        return;
    }
    out.push(word.to_owned());
}

/// The fraction of the distinct `needles` found among `haystack` words.
///
/// A needle matches a haystack word exactly, or by prefix when both are at
/// least four characters long (`sign` matches `signin`, `signing`). A
/// prefix match counts in full when the two words differ by at most four
/// characters (`sign` / `signin`) and half otherwise (`sign` /
/// `significantly`). Each needle counts once; the result is in `0..=1`.
pub fn lexical(needles: &[String], haystack: &[String]) -> f32 {
    let mut distinct: Vec<&String> = Vec::new();
    for n in needles {
        if !distinct.contains(&n) {
            distinct.push(n);
        }
    }
    if distinct.is_empty() {
        return 0.0;
    }
    let mut hits = 0.0f32;
    for n in &distinct {
        let n = n.as_str();
        let full = haystack.iter().any(|h| h == n);
        let near = haystack.iter().any(|h| {
            h.len() >= 4
                && (h.starts_with(n) || n.starts_with(h.as_str()))
                && h.len().abs_diff(n.len()) <= 4
        });
        let partial = !near
            && n.len() >= 4
            && haystack
                .iter()
                .any(|h| h.len() >= 4 && (h.starts_with(n) || n.starts_with(h.as_str())));
        if full || near {
            hits += 1.0;
        } else if partial {
            hits += 0.5;
        }
    }
    hits / distinct.len() as f32
}

/// Words that mark pagination or "more" controls.
const MORE_WORDS: &[&str] = &["next", "older", "previous", "prev", "more", "load"];

/// Whether an exit's name is a bare pagination control ("Next", "Older
/// posts →", "2").
pub fn is_pagination(name: &str) -> bool {
    let words = tokenize(name);
    if words.is_empty() {
        return name
            .chars()
            .all(|c| c.is_ascii_digit() || c.is_whitespace());
    }
    words.len() <= 2
        && words
            .iter()
            .any(|w| MORE_WORDS.contains(&w.as_str()) || w.chars().all(|c| c.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenize_drops_stopwords_and_case() {
        assert_eq!(
            tokenize("Sign in to the Example account!"),
            vec!["sign", "example", "account"]
        );
        assert_eq!(tokenize("Rust 1.75 is out"), vec!["rust", "1", "75"]);
    }

    #[test]
    fn lexical_scores_exact_and_prefix_matches_once() {
        let needles = tokenize("sign in to github");
        let hay = tokenize("Sign in · GitHub");
        assert_eq!(lexical(&needles, &hay), 1.0);
        let hay = tokenize("signin to githubing");
        assert_eq!(lexical(&needles, &hay), 1.0);
        let hay = tokenize("significantly github");
        assert_eq!(lexical(&needles, &hay), 0.75);
        let hay = tokenize("pricing plans");
        assert_eq!(lexical(&needles, &hay), 0.0);
        assert_eq!(lexical(&[], &hay), 0.0);
    }

    #[test]
    fn pagination_names() {
        assert!(is_pagination("Next"));
        assert!(is_pagination("Older posts"));
        assert!(is_pagination("2"));
        assert!(!is_pagination("Delete account"));
        assert!(!is_pagination("Show older posts from the archive"));
    }
}
