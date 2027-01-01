//! The session against recorded pages: the gate, the audit chain, macros
//! and a decider, with no browser involved.

use si_browser::decider::{HeuristicDecider, HttpDecider, ScriptedDecider};
use si_browser::gate::{Policy, Scope};
use si_browser::macro_lang::{ApprovalStore, Macro};
use si_browser::session::Outcome;
use si_browser::verb::{Class, Verb};
use si_browser::Session;
use si_cdp::replay::ReplayTransport;
use std::collections::BTreeMap;

fn fixture(name: &str) -> serde_json::Value {
    let text = match name {
        "signin.json" => include_str!("../../../fixtures/raw/signin.json"),
        "reset.json" => include_str!("../../../fixtures/raw/reset.json"),
        "products.json" => include_str!("../../../fixtures/raw/products.json"),
        "frames.json" => include_str!("../../../fixtures/raw/frames.json"),
        _ => panic!("no fixture {name}"),
    };
    serde_json::from_str(text).expect("fixture is JSON")
}

fn transport() -> ReplayTransport {
    ReplayTransport::new(vec![
        fixture("signin.json"),
        fixture("reset.json"),
        fixture("products.json"),
    ])
    .expect("replay")
}

fn act(session: &mut Session<ReplayTransport>, line: &str) -> Outcome {
    session.act(Verb::parse(line).unwrap()).expect("act")
}

#[test]
fn reads_and_navigation_are_free_and_commit_needs_a_grant() {
    let mut session =
        Session::new(transport(), Policy::standard(), Some("sign in".into())).expect("session");
    assert!(matches!(
        act(&mut session, "look"),
        Outcome::Observed { .. }
    ));
    assert!(matches!(
        act(&mut session, "look i2"),
        Outcome::Detail { .. }
    ));
    assert!(
        matches!(
            act(&mut session, "fill i1 ada@example.org"),
            Outcome::Observed { .. }
        ),
        "an ordinary field is free"
    );
    match act(&mut session, "fill i2 hunter2") {
        Outcome::Refused {
            need_grant: Some(Class::Credential),
            verb,
            ..
        } => assert_eq!(verb, "fill i2 [redacted, 7 chars]"),
        other => panic!("credential fill should need a grant: {other:?}"),
    }
    match act(&mut session, "click b1") {
        Outcome::Refused {
            need_grant: Some(Class::Commit),
            ..
        } => {}
        other => panic!("submitting should need a grant: {other:?}"),
    }
    match act(&mut session, "press Enter") {
        Outcome::Refused {
            need_grant: Some(Class::Commit),
            ..
        } => {}
        other => panic!("Enter in a form should commit: {other:?}"),
    }
    session.grant(Scope::Class(Class::Credential), Some(2));
    assert!(matches!(
        act(&mut session, "fill i2 hunter2"),
        Outcome::Observed { .. }
    ));
    session.grant(Scope::Class(Class::Commit), Some(1));
    assert!(matches!(
        act(&mut session, "click b1"),
        Outcome::Observed { .. }
    ));
    assert!(
        matches!(
            act(&mut session, "click b1"),
            Outcome::Refused {
                need_grant: Some(Class::Commit),
                ..
            }
        ),
        "a 1-step grant is spent"
    );

    // the audit chain never saw the password
    let log = session.audit().to_jsonl();
    assert!(!log.contains("hunter2"), "{log}");
    assert!(log.contains("fill i2 [redacted, 7 chars]"));
    assert!(session.audit().verify().is_ok());
    let decisions: Vec<String> = session
        .audit()
        .records()
        .iter()
        .map(|r| r.decision.clone())
        .collect();
    assert_eq!(decisions.iter().filter(|d| *d == "granted").count(), 2);
}

#[test]
fn following_exits_navigates_and_history_loops_are_noted() {
    let mut session = Session::new(
        transport(),
        Policy::standard(),
        Some("reset my password".into()),
    )
    .expect("session");
    let exit = session.room().exits[0].id.clone();
    assert!(matches!(
        act(&mut session, &format!("go {exit}")),
        Outcome::Observed { .. }
    ));
    assert!(
        session.snapshot().url.ends_with("reset.html"),
        "{}",
        session.snapshot().url
    );
    assert!(session.snapshot().title.contains("Reset your password"));
    assert!(matches!(
        act(&mut session, "back"),
        Outcome::Observed { .. }
    ));
    assert!(session.snapshot().url.ends_with("signin.html"));
    act(&mut session, &format!("go {exit}"));
    act(&mut session, "back");
    let text = si_page::room::render(session.room());
    assert!(
        text.contains("going in circles") || text.contains("Back at this document"),
        "{text}"
    );
}

#[test]
fn host_policy_and_abort() {
    let policy = Policy {
        blocked_hosts: vec!["bank.example".into()],
        ..Policy::standard()
    };
    let mut session = Session::new(transport(), policy, None).expect("session");
    assert!(matches!(
        act(&mut session, "goto https://secure.bank.example/pay"),
        Outcome::Refused { .. }
    ));
    assert!(session
        .audit()
        .records()
        .iter()
        .any(|r| r.decision == "refused"
            && r.reason
                .as_deref()
                .unwrap_or("")
                .contains("blocked by policy")));

    assert!(session.abort("").is_err());
    session.abort("operator saw a checkout").unwrap();
    assert!(matches!(
        act(&mut session, "go e2"),
        Outcome::Refused { latched: true, .. }
    ));
    assert!(
        matches!(act(&mut session, "look"), Outcome::Observed { .. }),
        "reads still work while latched"
    );
    assert!(session.gate().latched().is_some());
    assert!(session.clear_abort());
    assert!(matches!(
        act(&mut session, "go e2"),
        Outcome::Observed { .. }
    ));
}

#[test]
fn macro_records_replays_and_needs_approval_for_gated_steps() {
    let recording_policy = Policy::permissive();
    let mut session = Session::new(transport(), recording_policy, None).expect("session");
    session.record_start();
    act(&mut session, "fill i2 hunter2");
    act(&mut session, "click b1");
    let steps = session.record_stop().expect("recording");
    assert_eq!(steps.len(), 2);
    // the start URL is the sign-in page, not the page the click landed on
    let m = Macro::compile(
        "signin",
        fixture("signin.json")["url"].as_str().unwrap(),
        steps,
    );
    assert_eq!(
        m.gated_classes(),
        [Class::Credential, Class::Commit].into_iter().collect()
    );

    // without approval, a standard-policy session refuses to run it
    let mut session = Session::new(transport(), Policy::standard(), None).expect("session");
    let run = session
        .run_macro(&m, &ApprovalStore::default(), &BTreeMap::new())
        .expect("run");
    assert!(!run.completed);
    assert!(
        run.reason
            .as_deref()
            .unwrap_or("")
            .contains("needs approval"),
        "{run:?}"
    );

    // with approval it runs, and the grants are gone afterwards
    let mut approvals = ApprovalStore::default();
    approvals.approve(&m);
    let run = session
        .run_macro(&m, &approvals, &BTreeMap::new())
        .expect("run");
    assert!(run.completed, "{run:?}");
    assert!(
        session.gate().grants().is_empty(),
        "macro grants are released"
    );
    assert!(session.audit().verify().is_ok());
    assert!(!session.audit().to_jsonl().contains("hunter2"));

    // an edited macro is refused
    let mut edited = m.clone();
    edited.steps[0].action = si_browser::macro_lang::Action::Click;
    let run = session
        .run_macro(&edited, &approvals, &BTreeMap::new())
        .expect("run");
    assert!(!run.completed && run.reason.unwrap().contains("edited"));
}

#[test]
fn a_scripted_run_reports_steps_tokens_and_grants() {
    let mut session = Session::new(
        transport(),
        Policy::standard(),
        Some("reset my password".into()),
    )
    .expect("session");
    let mut decider = ScriptedDecider::from_lines(&[
        "look",
        "go e6",
        "need credential the form wants a code",
        "look",
    ]);
    let report = session.run(&mut decider, None).expect("run");
    assert_eq!(report.status, "need_grant");
    assert_eq!(
        report.need_grant.as_ref().map(|(c, _)| c.as_str()),
        Some("credential")
    );
    assert!(report.steps >= 2, "{report:?}");
    assert!(report.tokens_est > 0);

    let mut session = Session::new(
        transport(),
        Policy::standard(),
        Some("show the products".into()),
    )
    .expect("session");
    let mut decider = HeuristicDecider;
    let report = session.run(&mut decider, Some(5)).expect("run");
    assert!(report.done, "{report:?}");
    assert!(
        session.snapshot().url.ends_with("products.html"),
        "{}",
        session.snapshot().url
    );

    let mut session = Session::new(transport(), Policy::standard(), None).expect("session");
    let policy = Policy {
        max_steps: 2,
        ..Policy::standard()
    };
    session.policy = policy;
    let mut decider = ScriptedDecider::from_lines(&["look", "look", "look", "look"]);
    let report = session.run(&mut decider, None).expect("run");
    assert_eq!(report.status, "step_limit");
    assert_eq!(report.steps, 2);
}

#[test]
fn an_http_decider_parses_a_model_answer_and_asks_for_grants() {
    use std::io::{Read, Write};
    // A model endpoint that answers with the verb it is told to answer with.
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let answers: Vec<&str> = vec![
        "Sure!\n```\nneed credential the form has a password\n```",
        "go e6",
        "done found it",
    ];
    std::thread::spawn(move || {
        for answer in answers {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 65536];
            let _ = stream.read(&mut buf);
            let body = format!(
                "{{\"choices\":[{{\"message\":{{\"content\":\"{}\"}}}}]}}",
                answer.replace('\n', "\\n")
            );
            let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
        }
    });
    let mut session = Session::new(
        transport(),
        Policy::standard(),
        Some("reset my password".into()),
    )
    .expect("session");
    let mut decider = HttpDecider::new(&format!("http://127.0.0.1:{port}"), "test-model");
    let report = session.run(&mut decider, Some(10)).expect("run");
    assert_eq!(report.status, "need_grant", "{report:?}");
    assert_eq!(decider.calls, 1);
    session.grant(Scope::Class(Class::Credential), None);
    let report = session.run(&mut decider, Some(10)).expect("run");
    assert!(report.done, "{report:?}");
    assert!(
        session.snapshot().url.ends_with("reset.html"),
        "{}",
        session.snapshot().url
    );
    assert!(decider
        .last_answer
        .as_deref()
        .unwrap_or("")
        .contains("done"));
}
