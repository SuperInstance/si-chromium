//! The protocol client against the mock browser, without Chrome.

use serde_json::json;
use si_cdp::{mock::MockBrowser, Browser, RecordingSource};
use si_page::{
    ingest,
    room::{self, RoomBudget},
};

fn fixture(name: &str) -> serde_json::Value {
    let text = match name {
        "signin.json" => include_str!("../../../fixtures/raw/signin.json"),
        "frames.json" => include_str!("../../../fixtures/raw/frames.json"),
        "child.json" => include_str!("../../../fixtures/raw/child.json"),
        "example.json" => include_str!("../../../fixtures/raw/example.json"),
        other => panic!("no fixture {other}"),
    };
    serde_json::from_str(text).expect("fixture is JSON")
}

#[test]
fn recording_over_the_wire_equals_recording_from_disk() {
    for name in ["signin.json", "frames.json", "child.json", "example.json"] {
        let value = fixture(name);
        let direct = RecordingSource::from_json(value.clone()).expect("fixture ingests");
        let mock = MockBrowser::start_one(value).expect("mock starts");
        let mut browser = Browser::connect(&mock.url).expect("connect");
        let mut page = browser.new_page().expect("page");
        page.enable().expect("enable");
        page.navigate(&direct.snapshot.url).expect("navigate");
        let over_the_wire = ingest::build(&page.capture().expect("capture")).expect("ingest");
        if over_the_wire != direct.snapshot {
            let a = serde_json::to_value(&over_the_wire).unwrap();
            let b = serde_json::to_value(&direct.snapshot).unwrap();
            for (k, v) in a.as_object().unwrap() {
                if v != &b[k] {
                    panic!(
                        "{name}: `{k}` differs over the wire:\n  wire: {}\n  disk: {}",
                        serde_json::to_string(v).unwrap(),
                        serde_json::to_string(&b[k]).unwrap()
                    );
                }
            }
        }
        let room_direct = room::build(
            &direct.snapshot,
            Some("sign in"),
            None,
            &RoomBudget::default(),
        );
        let room_wire = room::build(
            &over_the_wire,
            Some("sign in"),
            None,
            &RoomBudget::default(),
        );
        assert_eq!(
            room::render(&room_direct),
            room::render(&room_wire),
            "{name}: room differs over the wire"
        );
        let calls = mock.calls();
        let methods: Vec<&str> = calls.iter().map(|(m, _)| m.as_str()).collect();
        for needed in [
            "Page.getFrameTree",
            "DOM.getDocument",
            "Accessibility.getFullAXTree",
            "Runtime.evaluate",
        ] {
            assert!(
                methods.contains(&needed),
                "{name}: the client never called {needed}"
            );
        }
    }
}

#[test]
fn fixtures_ingest_with_the_expected_shape() {
    let signin = RecordingSource::from_json(fixture("signin.json")).expect("signin");
    assert_eq!(signin.snapshot.stats.raw_nodes, 107);
    assert_eq!(
        signin.snapshot.stats.credential_fields, 2,
        "password and one-time code"
    );
    let passwords: Vec<_> = signin
        .snapshot
        .nodes
        .iter()
        .filter(|n| n.credential)
        .collect();
    assert!(passwords
        .iter()
        .all(|n| n.value == si_page::Value::Redacted));
    assert_eq!(signin.snapshot.frames[0].trust, si_page::Trust::Main);
    let text = room::render(&room::build(
        &signin.snapshot,
        Some("forgot my password"),
        None,
        &RoomBudget::default(),
    ));
    assert!(
        text.contains("i2 textbox \"Password\" [credential: value hidden; filling needs a grant]"),
        "{text}"
    );

    let frames = RecordingSource::from_json(fixture("frames.json")).expect("frames");
    let trusts: Vec<si_page::Trust> = frames.snapshot.frames.iter().map(|f| f.trust).collect();
    assert_eq!(
        trusts,
        vec![
            si_page::Trust::Main,
            si_page::Trust::SameOrigin,
            si_page::Trust::Sandboxed,
            si_page::Trust::CrossOrigin
        ]
    );
    assert_eq!(
        frames.snapshot.stats.credential_fields, 1,
        "the password inside the shadow root"
    );
}

#[test]
fn actions_reach_the_browser_as_input_events() {
    let mock = MockBrowser::start_one(fixture("signin.json")).expect("mock starts");
    let mut browser = Browser::connect(&mock.url).expect("connect");
    let mut page = browser.new_page().expect("page");
    page.enable().expect("enable");
    page.navigate("file:///x/signin.html").expect("navigate");
    page.click(5).expect("click");
    page.fill(6, "hunter2").expect("fill");
    assert!(page.select(8, "Europe").expect("select"));
    page.press("Enter").expect("press");
    page.scroll(si_page::source::Scroll::Down, 400)
        .expect("scroll");
    page.back().expect("back");
    page.forward().expect("forward");
    page.reload().expect("reload");
    let methods: Vec<String> = mock.calls().iter().map(|(m, _)| m.clone()).collect();
    for needed in [
        "Input.dispatchMouseEvent",
        "Input.insertText",
        "Input.dispatchKeyEvent",
        "Runtime.callFunctionOn",
        "Page.navigateToHistoryEntry",
        "Page.reload",
    ] {
        assert!(methods.iter().any(|m| m == needed), "missing {needed}");
    }
    let insert = mock
        .calls()
        .iter()
        .find(|(m, _)| m == "Input.insertText")
        .map(|(_, p)| p.clone())
        .expect("insert");
    assert_eq!(insert["text"], json!("hunter2"));
    assert!(
        mock.calls()
            .iter()
            .any(|(m, p)| m == "Page.navigateToHistoryEntry" && p["entryId"] == json!(0)),
        "back goes to the previous entry"
    );
}

#[test]
fn large_messages_cross_the_socket_intact() {
    // A page with one 3 MB text node: the response frame needs a 64-bit length.
    let big = "x".repeat(3 * 1024 * 1024 + 7);
    let recording = json!({
        "title": "big", "url": "file:///big.html",
        "frames": [{ "id": "f0", "parentId": null, "origin": "file://", "url": "file:///big.html" }],
        "ax": [{ "frameId": "f0", "nodes": [
            { "nodeId": "1", "ignored": false, "role": { "type": "role", "value": "RootWebArea" }, "name": { "type": "computedString", "value": "big" }, "childIds": ["2"], "backendDOMNodeId": 1 },
            { "nodeId": "2", "ignored": false, "role": { "type": "role", "value": "paragraph" }, "parentId": "1", "childIds": ["3"] },
            { "nodeId": "3", "ignored": false, "role": { "type": "role", "value": "StaticText" }, "name": { "type": "computedString", "value": big }, "parentId": "2", "childIds": [] }
        ] }],
        "dom": []
    });
    let mock = MockBrowser::start_one(recording).expect("mock starts");
    let mut browser = Browser::connect(&mock.url).expect("connect");
    let mut page = browser.new_page().expect("page");
    page.enable().expect("enable");
    page.navigate("file:///big.html").expect("navigate");
    let raw = page.capture().expect("capture");
    let snap = ingest::build(&raw).expect("ingest");
    let para = snap
        .nodes
        .iter()
        .find(|n| n.role == si_page::Role::Paragraph)
        .expect("paragraph");
    assert_eq!(
        para.text.chars().count(),
        si_page::ingest::MAX_TEXT_CHARS,
        "text is capped at ingest"
    );
}

#[test]
fn unknown_commands_fail_loudly() {
    let mock = MockBrowser::start_one(fixture("child.json")).expect("mock starts");
    let mut browser = Browser::connect(&mock.url).expect("connect");
    let err = browser
        .connection()
        .call("Target.getTargets", json!({}), None);
    assert!(
        matches!(err, Err(si_cdp::CdpError::Chrome(-32601, _))),
        "{err:?}"
    );
}
