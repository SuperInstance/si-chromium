//! # si-cdp
//!
//! Chrome, over the DevTools Protocol, with nothing in between.
//!
//! - [`ws`]: a WebSocket client written for this crate (handshake, masking,
//!   fragmentation, 64-bit lengths, ping/pong).
//! - [`rpc`]: JSON-RPC 2.0 with sessions, one request in flight.
//! - [`browser`]: launching Chrome, attaching to a page, recording a page
//!   (frames, every frame's accessibility tree, DOM facts) and acting on it
//!   (click, fill, select, press, scroll, history).
//! - [`source`]: a live page as a `PageSource` and `Transport`.
//! - [`replay`]: a recording on disk as a `PageSource`.
//! - [`mock`]: a mock browser for tests, speaking the same protocol.
//!
//! The crate never builds a page snapshot itself. It produces a recording
//! in Chrome's shape and hands it to `si_page::ingest`, so redaction and
//! trust classification have one implementation for live pages, recordings
//! and the mock alike.
//!
//! Only loopback is accepted for the debugging endpoint, and only `ws://`.

#![forbid(unsafe_code)]
#![allow(missing_docs)] // data-carrying structs are documented at the type, not per field

pub mod browser;
pub mod http;
pub mod mock;
pub mod replay;
pub mod rpc;
pub mod source;
pub mod ws;

pub use browser::{Browser, LaunchOptions, Page};
pub use replay::RecordingSource;
pub use rpc::{CdpError, Connection, Event};
pub use source::{AnyTransport, CdpSource, TransportOptions};
