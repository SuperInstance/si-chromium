//! A minimal HTTP/1.1 POST client for a local model endpoint.
//!
//! Plain HTTP only. The intended servers (llama.cpp, ollama, vLLM, LM
//! Studio) run on the same machine as the browser, and a debugging session
//! should not grow a TLS stack to talk to them.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

/// POST a JSON body; return the status code and the response body.
pub fn post_json(
    url: &str,
    body: &serde_json::Value,
    timeout: Duration,
) -> Result<(u16, String), String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| format!("{url}: only http:// model endpoints are supported"))?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rfind(':') {
        Some(i) => (
            authority[..i].to_owned(),
            authority[i + 1..].parse::<u16>().map_err(|_| "bad port")?,
        ),
        None => (authority.to_owned(), 80),
    };
    let payload = body.to_string();
    let mut stream = TcpStream::connect((host.as_str(), port))
        .map_err(|e| format!("connect {host}:{port}: {e}"))?;
    stream.set_read_timeout(Some(timeout)).ok();
    stream.set_write_timeout(Some(timeout)).ok();
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("response has no header end")?;
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or("response has no status code")?;
    Ok((
        status,
        String::from_utf8_lossy(&raw[split + 4..]).to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;
    #[test]
    fn refuses_non_http() {
        assert!(super::post_json(
            "https://x.org/v1/chat/completions",
            &serde_json::json!({}),
            Duration::from_secs(1)
        )
        .is_err());
        assert!(super::post_json(
            "http://127.0.0.1:1/x",
            &serde_json::json!({}),
            Duration::from_secs(1)
        )
        .is_err());
    }
}
