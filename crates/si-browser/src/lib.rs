//! # si-browser
//!
//! The session an agent runs in: a small verb grammar, a capability gate,
//! an audit chain, macros that replay without a model, and deciders that
//! choose the next verb.
//!
//! The safety model in one paragraph. Reading is free. Moving within the
//! host policy is free. Typing into an ordinary field is free. Anything
//! that could change the world needs a *grant* an operator gives: typing a
//! password, submitting a form, clicking "Delete". An `abort` latches the
//! gate until an operator clears it. Every attempt, allowed or not, is
//! sealed into a hash chain, and credential values never enter it.
//!
//! The agent-facing model is the [`Room`](si_page::Room) from `si-page`;
//! the browser is any [`PageSource`] + [`Transport`], so a session runs
//! against a live Chrome, a recording or the mock browser unchanged.

#![forbid(unsafe_code)]
#![allow(missing_docs)] // data-carrying structs are documented at the type, not per field
#![allow(clippy::too_many_arguments)]

pub mod audit;
pub mod decider;
pub mod gate;
pub mod http;
pub mod macro_lang;
pub mod session;
pub mod sha256;
pub mod verb;

pub use audit::{AuditError, AuditLog, AuditRecord};
pub use decider::{
    CascadeDecider, Decider, Decision, HeuristicDecider, HttpDecider, ScriptedDecider, Turn,
};
pub use gate::{Decision as GateDecision, Gate, GateStats, Grant, Policy, Scope};
pub use macro_lang::{
    Action, Anchor, ApprovalStore, Expect, Macro, MacroRun, MacroStep, RecordedStep,
};
pub use session::{Outcome, RunReport, Session};
pub use si_page::source::{PageSource, Scroll, SourceError, Transport};
pub use verb::{Class, Focus, Verb, VerbError};
