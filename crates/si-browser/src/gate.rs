//! The capability gate: who may do what, for how long.
//!
//! An agent reads freely and moves around freely within the host policy.
//! Everything that could change the world outside the page needs a
//! *grant*: submitting a form, typing a password, following a download
//! link. A grant is given by an operator (or by an approved macro, for the
//! duration of its run), covers one class or one target, and expires after
//! a number of steps.
//!
//! An `abort` latches the gate: every verb that is not a read is refused
//! until an operator clears it, and every grant is dropped. The order of
//! checks is fixed and tested, because the order is the security property:
//!
//! 1. latched? → [`Decision::Latched`]
//! 2. class blocked by policy? → [`Decision::Refused`]
//! 3. class allowed without grant? → [`Decision::Allow`]
//! 4. a live grant covers it? → [`Decision::Granted`]
//! 5. otherwise → [`Decision::NeedGrant`]
//!
//! Host checks happen before this, in [`Policy::check_url`].

use crate::verb::Class;
use std::collections::{BTreeMap, BTreeSet};

/// What an agent may do without asking.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    /// Classes allowed without a grant.
    pub allowed: BTreeSet<Class>,
    /// Classes no grant can unlock.
    pub blocked: BTreeSet<Class>,
    /// Hosts (and their subdomains) the agent may never navigate to.
    pub blocked_hosts: Vec<String>,
    /// When not empty, the only hosts the agent may navigate to.
    pub allowed_hosts: Vec<String>,
    /// A session ends after this many steps, grant or no grant.
    pub max_steps: usize,
    /// Grants expire after this many steps unless made session-long.
    pub grant_ttl_steps: u32,
    /// URL schemes the agent may navigate to. `file` is not among them by
    /// default: an agent that can read local files can copy them into a
    /// form, and typing into an ordinary field needs no grant. A session
    /// that *starts* on a local file adds `file` itself.
    pub allowed_schemes: Vec<String>,
}

impl Default for Policy {
    fn default() -> Policy {
        Policy::standard()
    }
}

impl Policy {
    /// Reads and navigation and ordinary interaction without a grant;
    /// credentials, commits and downloads need one; downloads can never be
    /// granted by class (target grants still work for an operator).
    pub fn standard() -> Policy {
        Policy {
            allowed: [Class::Read, Class::Navigate, Class::Interact]
                .into_iter()
                .collect(),
            blocked: BTreeSet::new(),
            blocked_hosts: Vec::new(),
            allowed_hosts: Vec::new(),
            max_steps: 200,
            grant_ttl_steps: 10,
            allowed_schemes: ["http", "https", "about", "blob", "data"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
        }
    }

    /// Everything but downloads without a grant. For tests and demos.
    pub fn permissive() -> Policy {
        Policy {
            allowed: [
                Class::Read,
                Class::Navigate,
                Class::Interact,
                Class::Credential,
                Class::Commit,
            ]
            .into_iter()
            .collect(),
            ..Policy::standard()
        }
    }

    fn host_of(url: &str) -> String {
        si_page::url::parse(url)
            .host
            .split(':')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
    }

    fn matches(host: &str, pattern: &str) -> bool {
        let p = pattern.trim().trim_start_matches("*.").to_ascii_lowercase();
        host == p || host.ends_with(&format!(".{p}"))
    }

    /// Whether the agent may navigate to `url`.
    pub fn check_url(&self, url: &str) -> Result<(), String> {
        let p = si_page::url::parse(url);
        if p.scheme.is_empty() || p.scheme == "javascript" {
            return Err(format!("refusing `{url}`: not an http(s) URL"));
        }
        if !self.allowed_schemes.contains(&p.scheme) {
            return Err(format!(
                "refusing `{url}`: scheme {} is not allowed",
                p.scheme
            ));
        }
        let host = Self::host_of(url);
        for bad in &self.blocked_hosts {
            if Self::matches(&host, bad) {
                return Err(format!("refusing `{url}`: {bad} is blocked by policy"));
            }
        }
        if !self.allowed_hosts.is_empty() && !host.is_empty() {
            let ok = self
                .allowed_hosts
                .iter()
                .any(|good| Self::matches(&host, good));
            if !ok {
                return Err(format!(
                    "refusing `{url}`: {host} is not on the allowed list"
                ));
            }
        }
        Ok(())
    }
}

/// What a grant covers.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    /// Every verb of one class.
    Class(Class),
    /// One room id (`b1`, `i2`): the narrowest grant there is.
    Target(String),
}

impl Scope {
    pub fn describe(&self) -> String {
        match self {
            Scope::Class(c) => format!("class {}", c.as_str()),
            Scope::Target(t) => format!("target {t}"),
        }
    }
}

/// One grant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    pub scope: Scope,
    /// Steps left, or `None` for the rest of the session.
    pub remaining: Option<u32>,
}

/// The gate's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Granted(Scope),
    Refused(String),
    NeedGrant(Class),
    Latched(String),
}

/// The gate itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Gate {
    latched: Option<String>,
    grants: Vec<Grant>,
    aborted_count: u32,
}

impl Gate {
    pub fn new() -> Gate {
        Gate::default()
    }

    pub fn check(&self, class: Class, target: Option<&str>, policy: &Policy) -> Decision {
        if let Some(reason) = &self.latched {
            if class != Class::Read {
                return Decision::Latched(reason.clone());
            }
        }
        if policy.blocked.contains(&class) {
            return Decision::Refused(format!(
                "{} is blocked by policy; no grant can unlock it",
                class.as_str()
            ));
        }
        if policy.allowed.contains(&class) {
            return Decision::Allow;
        }
        for g in &self.grants {
            let covers = match &g.scope {
                Scope::Class(c) => *c == class,
                Scope::Target(t) => target == Some(t.as_str()),
            };
            if covers {
                return Decision::Granted(g.scope.clone());
            }
        }
        Decision::NeedGrant(class)
    }

    /// Give a grant for `ttl` steps, or for the session when `ttl` is
    /// `None`. Returns the grant's description.
    pub fn grant(&mut self, scope: Scope, ttl: Option<u32>) -> String {
        self.grants.retain(|g| g.scope != scope);
        self.grants.push(Grant {
            scope: scope.clone(),
            remaining: ttl,
        });
        let d = scope.describe();
        match ttl {
            Some(n) => format!("{d} for {n} steps"),
            None => format!("{d} for the rest of the session"),
        }
    }

    pub fn release(&mut self, scope: &Scope) {
        self.grants.retain(|g| &g.scope != scope);
    }

    pub fn release_all(&mut self) {
        self.grants.clear();
    }

    /// Drop expired grants after a step.
    pub fn tick(&mut self) {
        self.grants.retain_mut(|g| match g.remaining {
            Some(n) => {
                if n <= 1 {
                    false
                } else {
                    g.remaining = Some(n - 1);
                    true
                }
            }
            None => true,
        });
    }

    pub fn grants(&self) -> &[Grant] {
        &self.grants
    }

    /// Latch against every non-read verb and drop every grant. An empty
    /// reason is refused: an abort nobody can explain is not an audit trail.
    pub fn abort(&mut self, reason: &str) -> Result<(), String> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err("abort needs a reason".into());
        }
        self.grants.clear();
        if self.latched.is_none() {
            self.latched = Some(reason.to_owned());
        }
        self.aborted_count += 1;
        Ok(())
    }

    /// An operator clears the latch. Grants are not restored.
    pub fn clear_abort(&mut self) -> bool {
        self.latched.take().is_some()
    }

    pub fn latched(&self) -> Option<&str> {
        self.latched.as_deref()
    }

    pub fn aborted_count(&self) -> u32 {
        self.aborted_count
    }
}

/// Counters for a report.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct GateStats {
    pub allowed: u32,
    pub granted: u32,
    pub refused: u32,
    pub need_grant: u32,
    pub latched: u32,
    pub by_class: BTreeMap<String, u32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_is_latched_then_blocked_then_allowed_then_grant() {
        let policy = Policy::standard();
        let mut gate = Gate::new();
        assert_eq!(gate.check(Class::Read, None, &policy), Decision::Allow);
        assert_eq!(gate.check(Class::Navigate, None, &policy), Decision::Allow);
        assert_eq!(
            gate.check(Class::Commit, Some("b1"), &policy),
            Decision::NeedGrant(Class::Commit)
        );
        gate.grant(Scope::Target("b1".into()), Some(3));
        assert_eq!(
            gate.check(Class::Commit, Some("b1"), &policy),
            Decision::Granted(Scope::Target("b1".into()))
        );
        assert_eq!(
            gate.check(Class::Commit, Some("b2"), &policy),
            Decision::NeedGrant(Class::Commit)
        );
        for _ in 0..3 {
            gate.tick();
        }
        assert!(
            gate.grants().is_empty(),
            "a 3-step grant is gone after 3 steps"
        );
        assert_eq!(
            gate.check(Class::Commit, Some("b1"), &policy),
            Decision::NeedGrant(Class::Commit)
        );

        gate.abort("operator saw a purchase").unwrap();
        assert_eq!(gate.check(Class::Read, None, &policy), Decision::Allow);
        assert_eq!(
            gate.check(Class::Navigate, None, &policy),
            Decision::Latched("operator saw a purchase".into())
        );
        assert!(gate.abort("").is_err());
        assert!(gate.clear_abort());
        assert_eq!(gate.check(Class::Navigate, None, &policy), Decision::Allow);

        let blocked = Policy {
            blocked: [Class::Download].into_iter().collect(),
            ..Policy::standard()
        };
        assert!(matches!(
            gate.check(Class::Download, Some("e1"), &blocked),
            Decision::Refused(_)
        ));
    }

    #[test]
    fn host_policy_blocks_subdomains_and_honours_allowlists() {
        let p = Policy {
            blocked_hosts: vec!["bank.example".into()],
            ..Policy::standard()
        };
        assert!(p.check_url("https://bank.example/pay").is_err());
        assert!(p.check_url("https://secure.bank.example/pay").is_err());
        assert!(p.check_url("https://notbank.example/").is_ok());
        assert!(p.check_url("ftp://x.org/").is_err());
        assert!(p.check_url("javascript:alert(1)").is_err());
        let allow = Policy {
            allowed_hosts: vec!["docs.example".into()],
            ..Policy::standard()
        };
        assert!(allow.check_url("https://docs.example/a").is_ok());
        assert!(allow.check_url("https://example.org/").is_err());
        assert!(
            allow.check_url("file:///tmp/x.html").is_err(),
            "local files are off by default"
        );
        let local = Policy {
            allowed_schemes: vec!["file".into()],
            ..Policy::standard()
        };
        assert!(local.check_url("file:///tmp/x.html").is_ok());
    }
}
