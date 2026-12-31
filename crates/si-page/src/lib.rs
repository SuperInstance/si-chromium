#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! # si-page
//!
//! Pages as an agent should see them: redacted, trust-tagged and small.
//!
//! A browser page is a hostile, verbose, layout-heavy tree. This crate turns
//! what a browser reports about a page into two things:
//!
//! - a [`PageSnapshot`](model::PageSnapshot): the page's accessibility nodes
//!   after [`ingest`] has folded layout away, classified every frame's
//!   trust, found credential fields by joining against the DOM and removed
//!   their values, and redacted URLs and text;
//! - a [`Room`](room::Room): the snapshot projected for one goal, with
//!   exits ranked against the goal and against where the agent has already
//!   been, forms and controls listed as objects, main text within a budget,
//!   and the rest one [`room::describe`] call away.
//!
//! ```ignore
//! // enabled once fixtures/raw/signin.json is recorded by `si-browser record`
//! use si_page::{ingest, room::{self, RoomBudget}, raw::RawPage};
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let recording: serde_json::Value = serde_json::from_str(include_str!("../../../fixtures/raw/signin.json"))?;
//! let raw = RawPage::from_json(&recording)?;
//! let snapshot = ingest::build(&raw)?;
//! let text = room::render(&room::build(&snapshot, Some("sign in"), None, &RoomBudget::default()));
//! println!("{text}");
//! # Ok(())
//! # }
//! ```
//!
//! Nothing here talks to a browser. [`PageSource`](source::PageSource) is the
//! seam a transport implements; `si-cdp` is the one that speaks the
//! DevTools Protocol.

pub mod ingest;
pub mod model;
pub mod nav;
pub mod rank;
pub mod raw;
pub mod room;
pub mod source;
pub mod url;

pub use model::{DomFact, FrameInfo, Node, NodeId, PageSnapshot, Props, Role, SnapshotStats, Trust, Value};
pub use room::{Room, RoomBudget, RoomStats};
pub use source::PageSource;

