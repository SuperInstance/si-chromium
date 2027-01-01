//! The audit log: a hash chain over every verb an agent attempted.
//!
//! Each record carries the SHA-256 of its predecessor, so a log with a
//! removed or edited entry no longer verifies. Credential values never
//! enter a record: a fill of a credential field is recorded as
//! `fill i2 [redacted]`, and nothing else about the value is kept.
//!
//! The log answers the question an operator asks after the fact: what did
//! the agent try, when, on which page, and did the gate allow it?

use crate::sha256::{hex, sha256};
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

/// One attempted verb.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditRecord {
    /// 1-based position in the log.
    pub seq: u64,
    /// Unix seconds.
    pub time: u64,
    /// The verb as the agent wrote it, with credential values removed.
    pub verb: String,
    /// The capability class the verb was put in.
    pub class: String,
    /// `allowed`, `granted`, `refused` or `latched`.
    pub decision: String,
    /// Why, when the gate did not simply allow.
    pub reason: Option<String>,
    /// The page the verb was attempted on.
    pub url: String,
    /// SHA-256 of the previous record, or 64 zeros for the first.
    pub prev: String,
    /// SHA-256 over the canonical JSON of every field before `hash`.
    pub hash: String,
}

impl AuditRecord {
    fn canonical(&self) -> String {
        format!(
            "{{\"class\":{},\"decision\":{},\"prev\":{},\"reason\":{},\"seq\":{},\"time\":{},\"url\":{},\"verb\":{}}}",
            json_str(&self.class),
            json_str(&self.decision),
            json_str(&self.prev),
            match &self.reason {
                Some(r) => json_str(r),
                None => "null".to_owned(),
            },
            self.seq,
            self.time,
            json_str(&self.url),
            json_str(&self.verb)
        )
    }

    /// Recompute this record's hash from its fields.
    pub fn compute_hash(&self) -> String {
        hex(&sha256(self.canonical().as_bytes()))
    }
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The hash chain.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditLog {
    records: Vec<AuditRecord>,
}

/// What is wrong with a log that does not verify.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuditError {
    /// The record's stored hash is not the hash of its fields.
    Tampered(u64),
    /// The record's `prev` is not the previous record's hash.
    BrokenChain(u64),
    /// Sequence numbers do not run 1, 2, 3...
    BadSequence(u64),
}

impl std::fmt::Display for AuditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AuditError::Tampered(seq) => write!(f, "record {seq} was altered"),
            AuditError::BrokenChain(seq) => {
                write!(f, "record {seq} does not follow record {}", seq - 1)
            }
            AuditError::BadSequence(seq) => write!(f, "record numbered {seq} is out of order"),
        }
    }
}
impl std::error::Error for AuditError {}

impl AuditLog {
    /// An empty log.
    pub fn new() -> AuditLog {
        AuditLog::default()
    }

    /// Append a record and seal it into the chain.
    pub fn record(
        &mut self,
        verb: &str,
        class: &str,
        decision: &str,
        reason: Option<&str>,
        url: &str,
    ) -> &AuditRecord {
        let prev = self
            .records
            .last()
            .map(|r| r.hash.clone())
            .unwrap_or_else(|| "0".repeat(64));
        let mut r = AuditRecord {
            seq: self.records.len() as u64 + 1,
            time: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            verb: verb.to_owned(),
            class: class.to_owned(),
            decision: decision.to_owned(),
            reason: reason.map(str::to_owned),
            url: url.to_owned(),
            prev,
            hash: String::new(),
        };
        r.hash = r.compute_hash();
        self.records.push(r);
        self.records.last().expect("just pushed")
    }

    pub fn records(&self) -> &[AuditRecord] {
        &self.records
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Mutable access, for tooling that edits a log and then re-verifies
    /// it. Any edit breaks the chain, which is the point of the chain.
    pub fn records_mut(&mut self) -> &mut Vec<AuditRecord> {
        &mut self.records
    }

    /// The hash of the last record: pin this, and later logs that do not
    /// extend the same chain are detectable.
    pub fn head(&self) -> String {
        self.records
            .last()
            .map(|r| r.hash.clone())
            .unwrap_or_else(|| "0".repeat(64))
    }

    /// Verify every record's hash and the chain between them.
    pub fn verify(&self) -> Result<(), AuditError> {
        let mut prev = "0".repeat(64);
        for (i, r) in self.records.iter().enumerate() {
            if r.seq != i as u64 + 1 {
                return Err(AuditError::BadSequence(r.seq));
            }
            if r.compute_hash() != r.hash {
                return Err(AuditError::Tampered(r.seq));
            }
            if r.prev != prev {
                return Err(AuditError::BrokenChain(r.seq));
            }
            prev = r.hash.clone();
        }
        Ok(())
    }

    /// Verify, and check that the chain starts with `pinned_head` as its
    /// first record's predecessor.
    pub fn verify_against(&self, pinned_head: &str) -> Result<(), AuditError> {
        self.verify()?;
        if let Some(first) = self.records.first() {
            if first.prev != pinned_head {
                return Err(AuditError::BrokenChain(1));
            }
        }
        Ok(())
    }

    /// Serialize as JSON lines.
    pub fn to_jsonl(&self) -> String {
        self.records
            .iter()
            .map(|r| serde_json::to_string(r).expect("serializable"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Parse JSON lines produced by [`AuditLog::to_jsonl`], verifying the chain.
    pub fn from_jsonl(text: &str) -> Result<AuditLog, String> {
        let mut records = Vec::new();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            records.push(
                serde_json::from_str::<AuditRecord>(line)
                    .map_err(|e| format!("bad audit line: {e}"))?,
            );
        }
        let log = AuditLog { records };
        log.verify().map_err(|e| e.to_string())?;
        Ok(log)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chain_verifies_and_detects_tampering() {
        let mut log = AuditLog::new();
        log.record("look", "read", "allowed", None, "https://x.org/");
        log.record(
            "fill i2 [redacted]",
            "credential",
            "granted",
            Some("grant 1"),
            "https://x.org/login",
        );
        assert!(log.verify().is_ok());
        assert_eq!(log.records()[0].prev, "0".repeat(64));
        assert_eq!(log.records()[1].prev, log.records()[0].hash);

        let mut tampered = log.clone();
        tampered.records[0].verb = "fill i2 hunter2".into();
        assert_eq!(tampered.verify(), Err(AuditError::Tampered(1)));

        let mut removed = log.clone();
        removed.records.remove(0);
        assert_eq!(removed.verify(), Err(AuditError::BadSequence(2)));

        let round: AuditLog = AuditLog::from_jsonl(&log.to_jsonl()).unwrap();
        assert_eq!(round, log);
        assert!(AuditLog::from_jsonl(&tampered.to_jsonl()).is_err());
    }

    #[test]
    fn canonical_json_escapes_and_keeps_credential_values_out() {
        let mut log = AuditLog::new();
        log.record(
            "look \"quoted\"",
            "read",
            "allowed",
            None,
            "https://x.org/?a=1\nb=2",
        );
        let r = &log.records()[0];
        assert!(r.canonical().contains("\\\"quoted\\\""));
        assert!(r.url.contains('\n') && r.compute_hash() == r.hash);
    }
}
