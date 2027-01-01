//! The session: one agent, one page, one gate, one audit log.
//!
//! [`Session`] ties the pieces together in a fixed pipeline for every verb:
//!
//! 1. classify the verb against the current page ([`verb::classify`]);
//! 2. for a navigation, check the destination against the host policy;
//! 3. ask the gate ([`Gate::check`]);
//! 4. record the attempt in the audit chain, whatever the answer;
//! 5. if allowed, perform it through the [`Transport`], then observe the
//!    page again: snapshot, history, room.
//!
//! ```no_run
//! use si_browser::{Policy, Session, verb::Verb};
//! # fn run(source: impl si_page::PageSource + si_page::source::Transport) -> Result<(), si_page::source::SourceError> {
//! let mut session = Session::new(source, Policy::standard(), Some("find the documentation".into()))?;
//! session.act(Verb::parse("look").unwrap())?;
//! session.act(Verb::parse("go e1").unwrap())?;
//! assert!(session.audit().verify().is_ok());
//! # Ok(())
//! # }
//! ```

use crate::audit::AuditLog;
use crate::gate::{Decision, Gate, GateStats, Policy, Scope};
use crate::macro_lang::{Action, Anchor, ApprovalStore, Macro, MacroRun, RecordedStep};
use crate::verb::{classify, Class, Focus, Verb};
use si_page::model::PageSnapshot;
use si_page::nav::NavHistory;
use si_page::room::{self, Room, RoomBudget};
use si_page::source::{PageSource, SourceError, Transport};

/// What came back from one verb.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The page was observed: the room text and its estimated tokens.
    Observed { text: String, est_tokens: usize },
    /// A detail or text chunk was read.
    Detail { text: String },
    /// The gate or the policy said no.
    Refused {
        verb: String,
        reason: String,
        need_grant: Option<Class>,
        latched: bool,
    },
    /// The browser could not do it.
    Failed { verb: String, error: String },
    /// The agent declared the task finished.
    Done { summary: String },
}

/// How a run ended.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunReport {
    pub goal: Option<String>,
    pub done: bool,
    pub summary: Option<String>,
    /// `done`, `step_limit`, `need_grant`, `latched` or `error`.
    pub status: String,
    pub steps: usize,
    pub url: String,
    /// Sum of the estimated tokens of every room the agent was shown.
    pub tokens_est: usize,
    /// Verbs that were refused, with reasons.
    pub refused: Vec<String>,
    /// The grant a decider asked for and why.
    pub need_grant: Option<(String, String)>,
    /// Hash of the last audit record.
    pub audit_head: String,
    /// The error that ended the run, when `status` is `error`.
    pub error: Option<String>,
}

/// A browser session under a policy.
pub struct Session<S> {
    source: S,
    pub policy: Policy,
    pub goal: Option<String>,
    pub budget: RoomBudget,
    snapshot: PageSnapshot,
    room: Room,
    history: NavHistory,
    gate: Gate,
    audit: AuditLog,
    stats: GateStats,
    focus: Focus,
    pub step: usize,
    done: Option<String>,
    tokens_est: usize,
    /// The document last observed; an action that does not change it is
    /// not a new arrival.
    last_key: String,
    recording: Option<Vec<RecordedStep>>,
    /// Macros a decider may ask to run, by name.
    pub macros: Vec<Macro>,
    /// Which of them an operator approved.
    pub approvals: ApprovalStore,
    /// Arguments for macro slots.
    pub macro_args: std::collections::BTreeMap<String, String>,
}

impl<S: PageSource + Transport> Session<S> {
    /// Start a session: observe the page the source is on.
    pub fn new(
        mut source: S,
        policy: Policy,
        goal: Option<String>,
    ) -> Result<Session<S>, SourceError> {
        let snapshot = source.snapshot()?;
        let mut history = NavHistory::new(64);
        history.observe(&snapshot.url);
        let room = room::build(
            &snapshot,
            goal.as_deref(),
            Some(&history),
            &RoomBudget::default(),
        );
        let tokens_est = room.stats.est_tokens;
        let mut policy = policy;
        // opening a local file is the operator's explicit choice and admits
        // `file:` for the session (the CLI relies on the same rule)
        if si_page::url::parse(&snapshot.url).scheme == "file"
            && !policy.allowed_schemes.iter().any(|s| s == "file")
        {
            policy.allowed_schemes.push("file".into());
        }
        let last_key = si_page::nav::normalize(&snapshot.url);
        let session = Session {
            source,
            policy,
            goal,
            budget: RoomBudget::default(),
            snapshot,
            room,
            history,
            gate: Gate::new(),
            audit: AuditLog::new(),
            stats: GateStats::default(),
            focus: Focus::default(),
            step: 0,
            done: None,
            tokens_est,
            last_key,
            recording: None,
            macros: Vec::new(),
            approvals: ApprovalStore::default(),
            macro_args: Default::default(),
        };
        Ok(session)
    }

    pub fn snapshot(&self) -> &PageSnapshot {
        &self.snapshot
    }

    /// The transport, for anything the traits do not cover.
    pub fn source_mut(&mut self) -> &mut S {
        &mut self.source
    }

    pub fn room(&self) -> &Room {
        &self.room
    }

    pub fn history(&self) -> &NavHistory {
        &self.history
    }

    pub fn gate(&self) -> &Gate {
        &self.gate
    }

    pub fn audit(&self) -> &AuditLog {
        &self.audit
    }

    pub fn stats(&self) -> &GateStats {
        &self.stats
    }

    pub fn done(&self) -> Option<&str> {
        self.done.as_deref()
    }

    pub fn into_parts(self) -> (S, AuditLog, Gate) {
        (self.source, self.audit, self.gate)
    }

    /// Change the room budget and re-render.
    pub fn set_budget(&mut self, budget: RoomBudget) {
        self.budget = budget;
        self.room = room::build(
            &self.snapshot,
            self.goal.as_deref(),
            Some(&self.history),
            &self.budget,
        );
    }

    /// Observe the page: snapshot, history, room.
    pub fn observe(&mut self) -> Result<Outcome, SourceError> {
        self.snapshot = self.source.snapshot()?;
        let key = si_page::nav::normalize(&self.snapshot.url);
        if key != self.last_key {
            self.last_key = key;
            self.history.observe(&self.snapshot.url);
        }
        self.room = room::build(
            &self.snapshot,
            self.goal.as_deref(),
            Some(&self.history),
            &self.budget,
        );
        self.tokens_est += self.room.stats.est_tokens;
        Ok(Outcome::Observed {
            text: room::render(&self.room),
            est_tokens: self.room.stats.est_tokens,
        })
    }

    fn log_attempt(&mut self, verb_text: &str, class: Class, decision: &str, reason: Option<&str>) {
        self.audit.record(
            verb_text,
            class.as_str(),
            decision,
            reason,
            &self.snapshot.url,
        );
        let entry = self
            .stats
            .by_class
            .entry(class.as_str().to_owned())
            .or_insert(0);
        *entry += 1;
    }

    /// Start recording a macro.
    pub fn record_start(&mut self) {
        self.recording = Some(Vec::new());
    }

    /// Stop recording; `None` when nothing was being recorded.
    pub fn record_stop(&mut self) -> Option<Vec<RecordedStep>> {
        self.recording.take()
    }

    pub fn is_recording(&self) -> bool {
        self.recording.is_some()
    }

    /// Perform one verb through the full pipeline.
    pub fn act(&mut self, verb: Verb) -> Result<Outcome, SourceError> {
        if self.step >= self.policy.max_steps {
            let text = verb.to_text(false);
            self.log_attempt(&text, Class::Read, "refused", Some("step limit reached"));
            self.stats.refused += 1;
            return Ok(Outcome::Refused {
                verb: text,
                reason: format!("step limit of {} reached", self.policy.max_steps),
                need_grant: None,
                latched: false,
            });
        }
        self.step += 1;
        let (class, target_url) = classify(&verb, &self.snapshot, &self.room, &self.focus);
        let node_id = verb.target().and_then(|t| self.room.index.get(t)).copied();
        let is_credential_fill = matches!(verb, Verb::Fill { .. })
            && node_id
                .map(|n| self.snapshot.node(n).credential)
                .unwrap_or(false);
        // URLs in a verb lose their credentials before anything is written
        let verb_text = si_page::url::redact_text(&verb.to_text(is_credential_fill)).0;

        // host policy, before the gate
        if let Some(url) = &target_url {
            if let Err(reason) = self.policy.check_url(url) {
                self.log_attempt(&verb_text, class, "refused", Some(&reason));
                self.stats.refused += 1;
                return Ok(Outcome::Refused {
                    verb: verb_text,
                    reason,
                    need_grant: None,
                    latched: false,
                });
            }
        }

        let decision = self.gate.check(class, verb.target(), &self.policy);
        let allowed = match &decision {
            Decision::Allow => {
                self.log_attempt(&verb_text, class, "allowed", None);
                self.stats.allowed += 1;
                true
            }
            Decision::Granted(scope) => {
                self.log_attempt(&verb_text, class, "granted", Some(&scope.describe()));
                self.stats.granted += 1;
                true
            }
            Decision::Refused(reason) => {
                self.log_attempt(&verb_text, class, "refused", Some(reason));
                self.stats.refused += 1;
                return Ok(Outcome::Refused {
                    verb: verb_text,
                    reason: reason.clone(),
                    need_grant: None,
                    latched: false,
                });
            }
            Decision::NeedGrant(needed) => {
                let reason = format!("{} needs a grant ({})", verb_text, needed.as_str());
                self.log_attempt(&verb_text, class, "refused", Some(&reason));
                self.stats.need_grant += 1;
                return Ok(Outcome::Refused {
                    verb: verb_text,
                    reason,
                    need_grant: Some(*needed),
                    latched: false,
                });
            }
            Decision::Latched(reason) => {
                self.log_attempt(&verb_text, class, "latched", Some(reason));
                self.stats.latched += 1;
                return Ok(Outcome::Refused {
                    verb: verb_text,
                    reason: format!("aborted: {reason}"),
                    need_grant: None,
                    latched: true,
                });
            }
        };
        let _ = allowed;

        let outcome = self.execute(&verb, node_id)?;
        if matches!(outcome, Outcome::Observed { .. }) {
            if let (Some(rec), Some(node)) = (&mut self.recording, node_id) {
                let n = self.snapshot.node(node);
                let action = match &verb {
                    Verb::Click { .. } => Some(Action::Click),
                    Verb::Fill { value, .. } => Some(Action::Fill(value.clone())),
                    Verb::Select { option, .. } => Some(Action::Select(option.clone())),
                    _ => None,
                };
                if let Some(action) = action {
                    rec.push(RecordedStep {
                        anchor: Anchor {
                            role: n.role.as_str().to_owned(),
                            name: n.name.clone(),
                            href: n.url.clone(),
                        },
                        action,
                        class,
                        url_after: self.snapshot.url.clone(),
                        title_after: self.snapshot.title.clone(),
                    });
                }
            }
        }
        self.gate.tick();
        Ok(outcome)
    }

    /// Run a macro: approve-check, grant its gated classes for its own
    /// steps, resolve every anchor on the live page, check expectations,
    /// and release the grants at the end.
    pub fn run_macro(
        &mut self,
        m: &Macro,
        approvals: &ApprovalStore,
        args: &std::collections::BTreeMap<String, String>,
    ) -> Result<MacroRun, SourceError> {
        let fail = |index: usize, reason: String| MacroRun {
            name: m.name.clone(),
            completed: false,
            failed_at: Some(index),
            reason: Some(reason),
            steps: m.steps.len(),
        };
        if !m.is_sealed() {
            return Ok(fail(
                0,
                format!("macro {} was edited after recording; re-record it", m.name),
            ));
        }
        if !m.matches_start(&self.snapshot.url) {
            return Ok(fail(
                0,
                format!(
                    "macro {} starts on {} but the page is {}",
                    m.name, m.start_url_prefix, self.snapshot.url
                ),
            ));
        }
        let gated = m.gated_classes();
        if !gated.is_empty() && !approvals.is_approved(m) {
            return Ok(fail(
                0,
                format!(
                    "macro {} needs approval for {} (hash {})",
                    m.name,
                    gated
                        .iter()
                        .map(|c| c.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    &m.hash[..16]
                ),
            ));
        }
        for class in &gated {
            self.gate
                .grant(Scope::Class(*class), Some(m.steps.len() as u32));
        }
        self.audit.record(
            &format!("macro {} ({})", m.name, &m.hash[..16]),
            "read",
            "granted",
            Some(&format!("{} steps", m.steps.len())),
            &self.snapshot.url,
        );
        let mut result = MacroRun {
            name: m.name.clone(),
            completed: true,
            failed_at: None,
            reason: None,
            steps: m.steps.len(),
        };
        for (i, step) in m.steps.iter().enumerate() {
            let Some(id) = crate::macro_lang::resolve(&step.anchor, &self.snapshot, &self.room)
            else {
                result = fail(
                    i,
                    format!(
                        "{} \"{}\" is not on the page",
                        step.anchor.role, step.anchor.name
                    ),
                );
                break;
            };
            let verb = match &step.action {
                Action::Click => Verb::Click { target: id },
                Action::Fill(text) => match crate::macro_lang::fill_slots(text, args) {
                    Ok(v) => Verb::Fill {
                        target: id,
                        value: v,
                    },
                    Err(e) => {
                        result = fail(i, e);
                        break;
                    }
                },
                Action::Select(option) => Verb::Select {
                    target: id,
                    option: option.clone(),
                },
                Action::Press(key) => Verb::Press { key: key.clone() },
            };
            match self.act(verb)? {
                Outcome::Refused { reason, .. } | Outcome::Failed { error: reason, .. } => {
                    result = fail(i, reason);
                    break;
                }
                _ => {}
            }
            if let Some(expect) = &step.expect {
                let page_text =
                    match si_page::room::text_chunk(&self.snapshot, &self.room, 0, usize::MAX) {
                        si_page::room::Detail::Text { text, .. } => text,
                        _ => String::new(),
                    };
                let ok = expect
                    .url_contains
                    .as_deref()
                    .map_or(true, |u| self.snapshot.url.contains(u))
                    && expect
                        .title_contains
                        .as_deref()
                        .map_or(true, |t| self.snapshot.title.contains(t))
                    && expect
                        .has_text
                        .as_deref()
                        .map_or(true, |t| page_text.contains(t));
                if !ok {
                    result = fail(
                        i,
                        format!(
                            "expectation after step {} did not hold (page is {})",
                            i + 1,
                            self.snapshot.url
                        ),
                    );
                    break;
                }
            }
        }
        for class in gated {
            self.gate.release(&Scope::Class(class));
        }
        if result.completed {
            self.audit.record(
                &format!("macro {} completed", m.name),
                "read",
                "allowed",
                None,
                &self.snapshot.url,
            );
        } else {
            self.audit.record(
                &format!(
                    "macro {} stopped: {}",
                    m.name,
                    result.reason.clone().unwrap_or_default()
                ),
                "read",
                "refused",
                None,
                &self.snapshot.url,
            );
        }
        Ok(result)
    }

    fn execute(
        &mut self,
        verb: &Verb,
        node_id: Option<si_page::NodeId>,
    ) -> Result<Outcome, SourceError> {
        let backend = || node_id.and_then(|n| self.snapshot.node(n).backend);
        let fail = |v: &Verb, e: SourceError| Outcome::Failed {
            verb: v.to_text(false),
            error: e.to_string(),
        };
        match verb {
            Verb::Done { summary } => {
                self.done = Some(summary.clone());
                self.log_attempt(&verb.to_text(false), Class::Read, "allowed", None);
                Ok(Outcome::Done {
                    summary: summary.clone(),
                })
            }
            Verb::Look { target: None } => self.observe(),
            Verb::Look { target: Some(id) } => match room::describe(&self.snapshot, &self.room, id)
            {
                Ok(detail) => Ok(Outcome::Detail {
                    text: room::render_detail(&detail),
                }),
                Err(e) => Ok(Outcome::Failed {
                    verb: verb.to_text(false),
                    error: e,
                }),
            },
            Verb::Read { offset } => Ok(Outcome::Detail {
                text: room::render_detail(&room::text_chunk(
                    &self.snapshot,
                    &self.room,
                    *offset,
                    4_000,
                )),
            }),
            Verb::Go { exit } => {
                let Some(url) = node_id.and_then(|n| self.snapshot.node(n).url.clone()) else {
                    return Ok(Outcome::Failed {
                        verb: verb.to_text(false),
                        error: format!("{exit} has no target"),
                    });
                };
                if let Err(e) = self.source.navigate(&url) {
                    return Ok(fail(verb, e));
                }
                self.observe()
            }
            Verb::Goto { url } => {
                if let Err(e) = self.source.navigate(url) {
                    return Ok(fail(verb, e));
                }
                self.observe()
            }
            Verb::Click { target } => {
                let Some(b) = backend() else {
                    return Ok(Outcome::Failed {
                        verb: verb.to_text(false),
                        error: format!("{target} cannot be clicked"),
                    });
                };
                if let Err(e) = self.source.click(b) {
                    return Ok(fail(verb, e));
                }
                if node_id
                    .map(|n| self.snapshot.node(n).role.is_field())
                    .unwrap_or(false)
                {
                    self.focus = Focus {
                        field_in_form: node_id.and_then(|n| self.snapshot.form_of(n)).is_some(),
                        credential: self.snapshot.node(node_id.unwrap()).credential,
                    };
                }
                self.observe()
            }
            Verb::Fill { target, value } => {
                let Some(b) = backend() else {
                    return Ok(Outcome::Failed {
                        verb: verb.to_text(false),
                        error: format!("{target} cannot be filled"),
                    });
                };
                if let Err(e) = self.source.fill(b, value) {
                    return Ok(fail(verb, e));
                }
                let n = node_id.unwrap_or_default();
                self.focus = Focus {
                    field_in_form: self.snapshot.form_of(n).is_some(),
                    credential: self.snapshot.node(n).credential,
                };
                self.observe()
            }
            Verb::Select { target, option } => {
                let Some(b) = backend() else {
                    return Ok(Outcome::Failed {
                        verb: verb.to_text(false),
                        error: format!("{target} cannot be selected"),
                    });
                };
                match self.source.select(b, option) {
                    Err(e) => return Ok(fail(verb, e)),
                    Ok(false) => {
                        return Ok(Outcome::Failed {
                            verb: verb.to_text(false),
                            error: format!("no option \"{option}\" on {target}"),
                        })
                    }
                    Ok(true) => {}
                }
                self.observe()
            }
            Verb::Press { key } => {
                if let Err(e) = self.source.press(key) {
                    return Ok(fail(verb, e));
                }
                self.observe()
            }
            Verb::Scroll { direction, amount } => {
                if let Err(e) = self.source.scroll(*direction, *amount) {
                    return Ok(fail(verb, e));
                }
                self.observe()
            }
            Verb::Back => {
                if let Err(e) = self.source.back() {
                    return Ok(fail(verb, e));
                }
                self.observe()
            }
            Verb::Forward => {
                if let Err(e) = self.source.forward() {
                    return Ok(fail(verb, e));
                }
                self.observe()
            }
            Verb::Reload => {
                if let Err(e) = self.source.reload() {
                    return Ok(fail(verb, e));
                }
                self.observe()
            }
        }
    }

    /// Operator: grant a capability.
    pub fn grant(&mut self, scope: Scope, ttl: Option<u32>) -> String {
        let d = self.gate.grant(scope, ttl);
        self.audit.record(
            &format!("grant {}", d),
            "read",
            "allowed",
            None,
            &self.snapshot.url,
        );
        d
    }

    /// Operator: release a grant.
    pub fn release(&mut self, scope: Scope) {
        self.gate.release(&scope);
        self.audit.record(
            &format!("release {}", scope.describe()),
            "read",
            "allowed",
            None,
            &self.snapshot.url,
        );
    }

    /// Operator: latch the session and drop every grant.
    pub fn abort(&mut self, reason: &str) -> Result<(), String> {
        self.gate.abort(reason)?;
        self.audit.record(
            &format!("abort {reason}"),
            "read",
            "allowed",
            None,
            &self.snapshot.url,
        );
        Ok(())
    }

    /// Operator: clear the latch.
    pub fn clear_abort(&mut self) -> bool {
        let cleared = self.gate.clear_abort();
        if cleared {
            self.audit
                .record("clear_abort", "read", "allowed", None, &self.snapshot.url);
        }
        cleared
    }

    /// Run a decider until it says `done`, hits the step limit, asks for
    /// a grant, or the gate latches.
    pub fn run(
        &mut self,
        decider: &mut dyn crate::decider::Decider,
        max_steps: Option<usize>,
    ) -> Result<RunReport, SourceError> {
        let max_steps = max_steps
            .unwrap_or(self.policy.max_steps)
            .min(self.policy.max_steps);
        let mut refused = Vec::new();
        let mut hint: Option<String> = None;
        let mut status = String::from("step_limit");
        let mut need_grant = None;
        let mut error = None;
        while self.step < max_steps {
            if self.done.is_some() {
                status = "done".into();
                break;
            }
            if self.gate.latched().is_some() {
                status = "latched".into();
                break;
            }
            let turn = crate::decider::Turn {
                step: self.step,
                goal: self.goal.as_deref(),
                room_text: &room::render(&self.room),
                url: &self.snapshot.url,
                room: &self.room,
                snapshot: &self.snapshot,
                hint: hint.as_deref(),
            };
            match decider.decide(&turn) {
                Err(e) => {
                    error = Some(e);
                    status = "error".into();
                    break;
                }
                Ok(crate::decider::Decision::NeedGrant(class, why)) => {
                    need_grant = Some((class.as_str().to_owned(), why));
                    status = "need_grant".into();
                    break;
                }
                Ok(crate::decider::Decision::Macro(name)) => {
                    let run = match self.macros.iter().find(|m| m.name == name) {
                        Some(m) => m.clone(),
                        None => {
                            error = Some(format!("no macro named {name}"));
                            status = "error".into();
                            break;
                        }
                    };
                    let (approvals, args) = (self.approvals.clone(), self.macro_args.clone());
                    let result = self.run_macro(&run, &approvals, &args)?;
                    if result.completed {
                        hint = Some(format!("Macro {} ran to completion.", name));
                    } else {
                        let reason = format!(
                            "macro {name} stopped: {}",
                            result.reason.clone().unwrap_or_default()
                        );
                        refused.push(reason.clone());
                        hint = Some(format!("The last macro failed: {reason}."));
                    }
                }
                Ok(crate::decider::Decision::Verb(verb)) => match self.act(verb)? {
                    Outcome::Refused { verb, reason, .. } => {
                        refused.push(format!("{verb}: {reason}"));
                        hint = Some(format!("The last verb was refused: {reason}."));
                    }
                    Outcome::Failed { verb, error } => {
                        refused.push(format!("{verb}: {error}"));
                        hint = Some(format!("The last verb failed: {error}."));
                    }
                    Outcome::Done { .. } => {
                        status = "done".into();
                    }
                    _ => hint = None,
                },
            }
        }
        if self.done.is_some() && status != "error" {
            status = "done".into();
        }
        Ok(RunReport {
            goal: self.goal.clone(),
            done: self.done.is_some(),
            summary: self.done.clone(),
            status,
            steps: self.step,
            url: self.snapshot.url.clone(),
            tokens_est: self.tokens_est,
            refused,
            need_grant,
            audit_head: self.audit.head(),
            error,
        })
    }
}
