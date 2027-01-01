//! URLs: parsing, origins, normalization and the forms a room shows.
//!
//! A small parser rather than a full one: it handles what browsers put in
//! accessibility trees (`href` resolved to an absolute URL, `file:` URLs,
//! `data:` URLs, relative references already resolved) and never panics on
//! anything.

/// The pieces of a URL this crate needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedUrl {
    /// Lower-case scheme (`https`, `file`, `data`...). Empty for a relative
    /// reference.
    pub scheme: String,
    /// `host:port`, without userinfo.
    pub host: String,
    pub path: String,
    /// Query parameters in order, not percent-decoded.
    pub query: Vec<(String, String)>,
    pub fragment: String,
    /// Whether a `user[:password]@` part was present.
    pub has_userinfo: bool,
}

impl ParsedUrl {
    /// `scheme://host` (or `scheme://host:port`); empty for relative URLs.
    pub fn origin(&self) -> String {
        if self.scheme.is_empty() {
            String::new()
        } else if self.scheme == "file" {
            "file://".to_owned()
        } else {
            format!("{}://{}", self.scheme, self.host)
        }
    }

    /// Path plus query, without the fragment: what identifies a document.
    pub fn path_and_query(&self) -> String {
        if self.query.is_empty() {
            self.path.clone()
        } else {
            let q: Vec<String> = self
                .query
                .iter()
                .map(|(k, v)| {
                    if v.is_empty() {
                        k.clone()
                    } else {
                        format!("{k}={v}")
                    }
                })
                .collect();
            format!("{}?{}", self.path, q.join("&"))
        }
    }
}

impl std::fmt::Display for ParsedUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.scheme.is_empty() {
            return write!(f, "{}", self.path_and_query());
        }
        write!(f, "{}://{}{}", self.scheme, self.host, self.path)?;
        if !self.query.is_empty() {
            write!(f, "?")?;
            for (i, (k, v)) in self.query.iter().enumerate() {
                if i > 0 {
                    write!(f, "&")?;
                }
                if v.is_empty() {
                    write!(f, "{k}")?;
                } else {
                    write!(f, "{k}={v}")?;
                }
            }
        }
        if !self.fragment.is_empty() {
            write!(f, "#{}", self.fragment)?;
        }
        Ok(())
    }
}

fn split_once_any(s: &str, chars: &[char]) -> (usize, Option<char>) {
    match s.find(|c: char| chars.contains(&c)) {
        Some(i) => (i, s[i..].chars().next()),
        None => (s.len(), None),
    }
}

/// Parse an absolute URL or a relative reference.
pub fn parse(url: &str) -> ParsedUrl {
    let mut out = ParsedUrl {
        scheme: String::new(),
        host: String::new(),
        path: String::new(),
        query: Vec::new(),
        fragment: String::new(),
        has_userinfo: false,
    };
    let url = url.trim();
    let mut rest = url;
    if let Some(idx) = url.find("://") {
        out.scheme = url[..idx].to_ascii_lowercase();
        rest = &url[idx + 3..];
    } else if url.starts_with("data:") || url.starts_with("about:") || url.starts_with("blob:") {
        // Opaque URLs: keep the head as scheme, everything after as path.
        let idx = url.find(':').unwrap_or(0);
        out.scheme = url[..idx].to_ascii_lowercase();
        out.path = url[idx + 1..].to_owned();
        return out;
    }
    if !out.scheme.is_empty() {
        let (end, _) = split_once_any(rest, &['/', '?', '#']);
        let authority = &rest[..end];
        if let Some(at) = authority.rfind('@') {
            out.has_userinfo = true;
            out.host = authority[at + 1..].to_owned();
        } else {
            out.host = authority.to_owned();
        }
        rest = &rest[end..];
    }
    let (end, _) = split_once_any(rest, &['?', '#']);
    out.path = rest[..end].to_owned();
    let after = &rest[end..];
    let after = after
        .strip_prefix('?')
        .or_else(|| after.strip_prefix('#'))
        .unwrap_or(after);
    if rest[end..].starts_with('?') {
        let (qend, _) = split_once_any(after, &['#']);
        for pair in after[..qend].split('&') {
            if pair.is_empty() {
                continue;
            }
            match pair.find('=') {
                Some(i) => out
                    .query
                    .push((pair[..i].to_owned(), pair[i + 1..].to_owned())),
                None => out.query.push((pair.to_owned(), String::new())),
            }
        }
        out.fragment = after[qend..].trim_start_matches('#').to_owned();
    } else {
        out.fragment = after.to_owned();
    }
    out
}

/// Resolve `reference` against `base`, enough for `href` and `src` values.
pub fn resolve(base: &str, reference: &str) -> String {
    if reference.contains("://")
        || reference.starts_with("data:")
        || reference.starts_with("about:")
    {
        return reference.to_owned();
    }
    let b = parse(base);
    if reference.starts_with('#') {
        return format!(
            "{}{}",
            ParsedUrl {
                fragment: String::new(),
                ..b
            },
            reference
        );
    }
    if reference.starts_with('/') {
        return format!("{}{}", b.origin(), reference);
    }
    let dir = match b.path.rfind('/') {
        Some(i) => &b.path[..i + 1],
        None => "/",
    };
    format!("{}{}{}", b.origin(), dir, reference)
}

/// Query parameter names whose value is a secret.
pub const SENSITIVE_QUERY_KEYS: &[&str] = &[
    "password",
    "passwd",
    "pwd",
    "pass",
    "token",
    "secret",
    "client_secret",
    "sig",
    "signature",
    "auth",
    "session",
    "sessionid",
    "apikey",
    "api_key",
    "access_token",
    "refresh_token",
    "id_token",
    "code",
    "credential",
    "otp",
];

fn is_sensitive_key(key: &str) -> bool {
    let k: String = key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    SENSITIVE_QUERY_KEYS.contains(&k.as_str())
}

/// Remove userinfo and the values of sensitive query parameters.
/// Returns the redacted URL and how many things were removed.
pub fn redact_url(url: &str) -> (String, usize) {
    let mut p = parse(url);
    let mut count = 0;
    if p.has_userinfo {
        count += 1;
        p.has_userinfo = false;
    }
    for (k, v) in p.query.iter_mut() {
        if !v.is_empty() && is_sensitive_key(k) {
            *v = "[redacted]".to_owned();
            count += 1;
        }
    }
    (p.to_string(), count)
}

/// Token shapes that are secrets wherever they appear in page text.
const SECRET_PREFIXES: &[&str] = &[
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "github_pat_",
    "sk-",
    "sk_live_",
    "rk_live_",
    "AKIA",
    "ASIA",
    "xoxb-",
    "xoxp-",
    "xapp-",
    "-----BEGIN",
];

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '=' || c == '/' || c == '+'
}

/// Redact URLs and secret-shaped tokens inside free text.
///
/// This is defence in depth for text the page chose to display; the
/// structural rules (credential fields, URL redaction at ingest) do the
/// real work. Returns the text and how many things were removed.
pub fn redact_text(text: &str) -> (String, usize) {
    let mut count = 0;
    // 1. userinfo in URLs embedded in text (text is already whitespace-
    //    collapsed when this runs, so words are separated by single spaces)
    let mut out = String::with_capacity(text.len());
    for (i, word) in text.split(' ').enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let mut redacted = false;
        if let Some(i) = word.find("://") {
            let tail = &word[i + 3..];
            let slash = tail.find('/').unwrap_or(tail.len());
            if let Some(at) = tail[..slash].find('@') {
                out.push_str(&word[..i + 3]);
                out.push_str(&tail[at + 1..]);
                count += 1;
                redacted = true;
            }
        }
        if !redacted {
            out.push_str(word);
        }
    }
    // 2. secret-shaped tokens
    let mut result = String::with_capacity(out.len());
    let mut i = 0;
    let chars: Vec<char> = out.chars().collect();
    while i < chars.len() {
        let tail: String = chars[i..].iter().take(24).collect();
        let hit = SECRET_PREFIXES.iter().find(|p| tail.starts_with(**p));
        if let Some(prefix) = hit {
            let plen = prefix.chars().count();
            let mut j = i + plen;
            while j < chars.len() && is_token_char(chars[j]) && j - i < 256 {
                j += 1;
            }
            if j - i - plen >= 8 {
                result.push_str(&tail[..plen]);
                result.push_str("[redacted]");
                count += 1;
                i = j;
                continue;
            }
        }
        result.push(chars[i]);
        i += 1;
    }
    (result, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_https_url_with_query_and_fragment() {
        let p = parse("https://user:pw@example.org:8443/a/b?x=1&y=2#frag");
        assert_eq!(p.scheme, "https");
        assert!(p.has_userinfo);
        assert_eq!(p.host, "example.org:8443");
        assert_eq!(p.path, "/a/b");
        assert_eq!(
            p.query,
            vec![("x".into(), "1".into()), ("y".into(), "2".into())]
        );
        assert_eq!(p.fragment, "frag");
        assert_eq!(p.origin(), "https://example.org:8443");
    }

    #[test]
    fn parses_file_and_data_urls() {
        let f = parse("file:///tmp/x.html#main");
        assert_eq!(f.scheme, "file");
        assert_eq!(f.path, "/tmp/x.html");
        assert_eq!(f.fragment, "main");
        assert_eq!(f.origin(), "file://");
        let d = parse("data:text/html,<p>opaque</p>");
        assert_eq!(d.scheme, "data");
        assert_eq!(d.path, "text/html,<p>opaque</p>");
    }

    #[test]
    fn redacts_userinfo_and_sensitive_query_values_only() {
        let (r, n) = redact_url("https://bob:hunter2@x.org/l?token=abc&q=hi&code=zzz");
        assert_eq!(n, 3);
        assert_eq!(r, "https://x.org/l?token=[redacted]&q=hi&code=[redacted]");
        let (r, n) = redact_url("https://x.org/l?q=hi");
        assert_eq!((r.as_str(), n), ("https://x.org/l?q=hi", 0));
    }

    #[test]
    fn redacts_embedded_userinfo_and_secret_tokens() {
        let (r, n) = redact_text("see https://a:b@host.example/x for details");
        assert_eq!(n, 1);
        assert_eq!(r, "see https://host.example/x for details");
        let (r, n) = redact_text("key ghp_0123456789abcdefghijABCDEFGHIJ1234 ok");
        assert_eq!(n, 1);
        assert!(r.starts_with("key ghp_[redacted] ok"), "{r}");
        // A short tail is not a token; left alone.
        let (r, n) = redact_text("sk-short");
        assert_eq!((r.as_str(), n), ("sk-short", 0));
    }

    #[test]
    fn resolves_relative_references() {
        assert_eq!(resolve("https://x.org/a/b", "/c"), "https://x.org/c");
        assert_eq!(resolve("https://x.org/a/b", "c"), "https://x.org/a/c");
        assert_eq!(resolve("https://x.org/a/b", "#f"), "https://x.org/a/b#f");
        assert_eq!(
            resolve("https://x.org/a/b", "https://y.org/"),
            "https://y.org/"
        );
    }
}
