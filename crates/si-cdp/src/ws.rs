//! A WebSocket client (RFC 6455) over a TCP stream.
//!
//! Written from scratch because the DevTools Protocol needs very little of
//! the protocol: a handshake, text frames, ping/pong, close, and payload
//! lengths past 65,535 bytes (a full accessibility tree of a large page is
//! megabytes). Client frames are masked as the protocol requires; the
//! server's are not.
//!
//! Only `ws://` is supported, on purpose: the DevTools Protocol lives on
//! localhost or inside a private network, and a browser's debugging port
//! should never be exposed to a network that is not trusted.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

/// Largest message accepted by default: 256 MiB.
pub const DEFAULT_MAX_MESSAGE: usize = 256 << 20;

/// A WebSocket failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsError {
    Io(String),
    Protocol(String),
    /// The peer closed the connection, with its status code when it sent one.
    Closed(Option<u16>),
    /// A message exceeded the configured maximum.
    TooLarge(usize),
    /// No frame arrived within the read timeout.
    Timeout,
}

impl std::fmt::Display for WsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WsError::Io(m) => write!(f, "i/o: {m}"),
            WsError::Protocol(m) => write!(f, "protocol: {m}"),
            WsError::Closed(Some(c)) => write!(f, "closed by peer (status {c})"),
            WsError::Closed(None) => write!(f, "closed by peer"),
            WsError::TooLarge(n) => write!(f, "message of {n} bytes exceeds the maximum"),
            WsError::Timeout => write!(f, "timed out waiting for a frame"),
        }
    }
}
impl std::error::Error for WsError {}

impl From<std::io::Error> for WsError {
    fn from(e: std::io::Error) -> Self {
        match e.kind() {
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => WsError::Timeout,
            _ => WsError::Io(e.to_string()),
        }
    }
}

/// A message from the peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close(Option<u16>),
}

const OP_CONT: u8 = 0x0;
const OP_TEXT: u8 = 0x1;
const OP_BINARY: u8 = 0x2;
const OP_CLOSE: u8 = 0x8;
const OP_PING: u8 = 0x9;
const OP_PONG: u8 = 0xA;

/// The pieces of a `ws://host:port/path` URL.
pub fn parse_ws_url(url: &str) -> Result<(String, u16, String), WsError> {
    let rest = url
        .strip_prefix("ws://")
        .ok_or_else(|| WsError::Protocol(format!("{url}: only ws:// URLs are supported")))?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rfind(':') {
        Some(i) => (
            authority[..i].to_owned(),
            authority[i + 1..]
                .parse::<u16>()
                .map_err(|_| WsError::Protocol(format!("{url}: bad port")))?,
        ),
        None => (authority.to_owned(), 80),
    };
    if host.is_empty() {
        return Err(WsError::Protocol(format!("{url}: no host")));
    }
    Ok((host, port, path.to_owned()))
}

pub fn base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

pub fn sha1(input: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let ml = (input.len() as u64).wrapping_mul(8);
    let mut data = input.to_vec();
    data.push(0x80);
    while data.len() % 64 != 56 {
        data.push(0);
    }
    data.extend_from_slice(&ml.to_be_bytes());
    for chunk in data.chunks(64) {
        let mut w = [0u32; 80];
        for (i, word) in chunk.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, &word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// A masking-key source. Not a cryptographic generator: masking exists so
/// that intermediaries cannot mistake framed data for HTTP, not for secrecy.
fn mask_key() -> [u8; 4] {
    use std::time::{SystemTime, UNIX_EPOCH};
    static COUNTER: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0x9E3779B97F4A7C15);
    let c = COUNTER.fetch_add(0x9E3779B97F4A7C15, std::sync::atomic::Ordering::Relaxed);
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut z = t ^ c ^ (&c as *const u64 as u64).rotate_left(17);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
    z ^= z >> 31;
    let b = z.to_le_bytes();
    [b[0], b[1], b[2], b[3]]
}

/// A WebSocket connection.
pub struct WebSocket {
    stream: TcpStream,
    max_message: usize,
    buf: Vec<u8>,
    closed: bool,
}

impl WebSocket {
    /// Connect to `ws://host:port/path` and complete the handshake.
    pub fn connect(url: &str, timeout: Duration) -> Result<WebSocket, WsError> {
        let (host, port, path) = parse_ws_url(url)?;
        let stream = TcpStream::connect((host.as_str(), port))?;
        WebSocket::handshake(stream, &host, &path, timeout)
    }

    /// Complete the handshake on an already-connected stream.
    pub fn handshake(
        mut stream: TcpStream,
        host: &str,
        path: &str,
        timeout: Duration,
    ) -> Result<WebSocket, WsError> {
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        stream.set_nodelay(true).ok();
        let mut nonce = [0u8; 16];
        nonce[..4].copy_from_slice(&mask_key());
        nonce[4..8].copy_from_slice(&mask_key());
        nonce[8..12].copy_from_slice(&mask_key());
        nonce[12..].copy_from_slice(&mask_key());
        let key = base64(&nonce);
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(request.as_bytes())?;
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            stream.read_exact(&mut byte)?;
            buf.push(byte[0]);
            if buf.ends_with(b"\r\n\r\n") {
                break;
            }
            if buf.len() > 16 * 1024 {
                return Err(WsError::Protocol("handshake response too large".into()));
            }
        }
        let head = String::from_utf8_lossy(&buf);
        let status = head.lines().next().unwrap_or_default();
        if !status.contains(" 101 ") {
            return Err(WsError::Protocol(format!("handshake refused: {status}")));
        }
        let mut accept = None;
        for line in head.lines().skip(1) {
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("sec-websocket-accept") {
                    accept = Some(v.trim().to_owned());
                }
            }
        }
        let mut expected = Vec::with_capacity(60);
        expected.extend_from_slice(key.as_bytes());
        expected.extend_from_slice(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
        let expected = base64(&sha1(&expected));
        match accept {
            Some(a) if a == expected => {}
            Some(a) => return Err(WsError::Protocol(format!("handshake accept mismatch: {a}"))),
            None => {
                return Err(WsError::Protocol(
                    "handshake without Sec-WebSocket-Accept".into(),
                ))
            }
        }
        Ok(WebSocket {
            stream,
            max_message: DEFAULT_MAX_MESSAGE,
            buf: Vec::new(),
            closed: false,
        })
    }

    /// Refuse messages larger than `bytes`.
    pub fn set_max_message(&mut self, bytes: usize) {
        self.max_message = bytes;
    }

    /// Change the read timeout for future receives.
    pub fn set_timeout(&mut self, timeout: Duration) -> Result<(), WsError> {
        self.stream.set_read_timeout(Some(timeout))?;
        self.stream.set_write_timeout(Some(timeout))?;
        Ok(())
    }

    fn fill(&mut self, want: usize) -> Result<(), WsError> {
        while self.buf.len() < want {
            let mut chunk = [0u8; 65536];
            let n = self.stream.read(&mut chunk)?;
            if n == 0 {
                return Err(WsError::Closed(None));
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
        Ok(())
    }

    fn read_frame(&mut self) -> Result<(bool, u8, Vec<u8>), WsError> {
        self.fill(2)?;
        let b0 = self.buf[0];
        let b1 = self.buf[1];
        let fin = b0 & 0x80 != 0;
        let opcode = b0 & 0x0F;
        if b0 & 0x70 != 0 {
            return Err(WsError::Protocol(
                "reserved bits set in frame header".into(),
            ));
        }
        let masked = b1 & 0x80 != 0;
        let mut len = u64::from(b1 & 0x7F);
        let mut header = 2;
        if len == 126 {
            self.fill(4)?;
            len = u64::from(u16::from_be_bytes([self.buf[2], self.buf[3]]));
            header = 4;
        } else if len == 127 {
            self.fill(10)?;
            let mut b = [0u8; 8];
            b.copy_from_slice(&self.buf[2..10]);
            len = u64::from_be_bytes(b);
            header = 10;
        }
        if len > self.max_message as u64 {
            return Err(WsError::TooLarge(len as usize));
        }
        let mask = if masked {
            self.fill(header + 4)?;
            let mut m = [0u8; 4];
            m.copy_from_slice(&self.buf[header..header + 4]);
            header += 4;
            Some(m)
        } else {
            None
        };
        self.fill(header + len as usize)?;
        let mut payload = self.buf[header..header + len as usize].to_vec();
        self.buf.drain(..header + len as usize);
        if let Some(m) = mask {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= m[i % 4];
            }
        }
        Ok((fin, opcode, payload))
    }

    fn write_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), WsError> {
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x80 | opcode);
        let len = payload.len();
        if len < 126 {
            frame.push(0x80 | len as u8);
        } else if len <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        let mask = mask_key();
        frame.extend_from_slice(&mask);
        for (i, b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i % 4]);
        }
        self.stream.write_all(&frame)?;
        Ok(())
    }

    /// Send a text frame.
    pub fn send_text(&mut self, text: &str) -> Result<(), WsError> {
        self.write_frame(OP_TEXT, text.as_bytes())
    }

    /// Send a binary frame.
    pub fn send_binary(&mut self, data: &[u8]) -> Result<(), WsError> {
        self.write_frame(OP_BINARY, data)
    }

    /// Send a close frame.
    pub fn close(&mut self, status: u16) -> Result<(), WsError> {
        let r = self.write_frame(OP_CLOSE, &status.to_be_bytes());
        self.closed = true;
        r
    }

    /// Receive the next message. Pings are answered transparently.
    pub fn recv(&mut self) -> Result<Message, WsError> {
        if self.closed {
            return Err(WsError::Closed(None));
        }
        let mut payload: Vec<u8> = Vec::new();
        let mut message_opcode: Option<u8> = None;
        loop {
            let (fin, opcode, data) = self.read_frame()?;
            match opcode {
                OP_PING => {
                    self.write_frame(OP_PONG, &data)?;
                    continue;
                }
                OP_PONG => return Ok(Message::Pong(data)),
                OP_CLOSE => {
                    let code = if data.len() >= 2 {
                        Some(u16::from_be_bytes([data[0], data[1]]))
                    } else {
                        None
                    };
                    let _ = self.write_frame(OP_CLOSE, &data);
                    self.closed = true;
                    return Err(WsError::Closed(code));
                }
                OP_TEXT | OP_BINARY => {
                    if message_opcode.is_some() {
                        return Err(WsError::Protocol(
                            "new data frame inside a fragmented message".into(),
                        ));
                    }
                    message_opcode = Some(opcode);
                    payload = data;
                }
                OP_CONT => {
                    if message_opcode.is_none() {
                        return Err(WsError::Protocol(
                            "continuation frame without a start".into(),
                        ));
                    }
                    payload.extend_from_slice(&data);
                    if payload.len() > self.max_message {
                        return Err(WsError::TooLarge(payload.len()));
                    }
                }
                _ => return Err(WsError::Protocol(format!("unknown opcode {opcode}"))),
            }
            if fin {
                break;
            }
        }
        match message_opcode {
            Some(OP_TEXT) => {
                Ok(Message::Text(String::from_utf8(payload).map_err(|_| {
                    WsError::Protocol("text frame is not UTF-8".into())
                })?))
            }
            Some(OP_BINARY) => Ok(Message::Binary(payload)),
            _ => Err(WsError::Protocol("message without an opcode".into())),
        }
    }

    /// Receive one text message.
    pub fn recv_text(&mut self) -> Result<String, WsError> {
        match self.recv()? {
            Message::Text(t) => Ok(t),
            Message::Pong(_) => self.recv_text(),
            other => Err(WsError::Protocol(format!("expected text, got {other:?}"))),
        }
    }
}

impl Drop for WebSocket {
    fn drop(&mut self) {
        if !self.closed {
            let _ = self.close(1000);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_and_sha1_match_known_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(&sha1(b"abc")), "qZk+NkcGgWq6PiVxeFDCbJzQ2J0=");
        assert_eq!(base64(&sha1(b"foobar")), "iEPX+SQWIR3p67lj/0zigSWTKHg=");
        assert_eq!(base64(&sha1(b"")), "2jmj7l5rSw0yVb/vlWAYkK/YBwk=");
        assert_eq!(
            base64(&sha1(b"The quick brown fox jumps over the lazy dog")),
            "L9ThxnotKPzthJ7hu3bnORuT6xI="
        );
    }

    #[test]
    fn parses_ws_urls() {
        assert_eq!(
            parse_ws_url("ws://127.0.0.1:9222/devtools/browser/x").unwrap(),
            ("127.0.0.1".into(), 9222, "/devtools/browser/x".into())
        );
        assert_eq!(
            parse_ws_url("ws://localhost").unwrap(),
            ("localhost".into(), 80, "/".into())
        );
        assert!(parse_ws_url("wss://x.org/").is_err());
        assert!(parse_ws_url("ws://").is_err());
    }
}
