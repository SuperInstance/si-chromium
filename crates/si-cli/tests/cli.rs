//! The command-line tool end to end, on recordings (no browser needed).

use std::io::Write;
use std::process::{Command, Stdio};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_si-browser")
}

fn root() -> std::path::PathBuf {
    // canonical, so that file:// URLs compare equal to the recordings' URLs
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn recording(name: &str) -> String {
    root()
        .join("fixtures/raw")
        .join(name)
        .to_string_lossy()
        .to_string()
}

fn run(args: &[&str]) -> (String, String, i32) {
    let out = Command::new(bin())
        .args(args)
        .current_dir(root())
        .output()
        .expect("run si-browser");
    (
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
        out.status.code().unwrap_or(-1),
    )
}

#[test]
fn room_prints_a_room_and_json_stats() {
    let (out, err, code) = run(&[
        "room",
        "--goal",
        "reset my password",
        "--recording",
        &recording("signin.json"),
    ]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Room: Sign in"), "{out}");
    assert!(out.contains("e6 \"Forgot your password?\""), "{out}");
    assert!(err.contains("~"), "{err}");
    let (out, _, _) = run(&["room", "--recording", &recording("signin.json"), "--json"]);
    let v: serde_json::Value = serde_json::from_str(&out).expect("json");
    assert_eq!(v["snapshot"]["credential_fields"], 2);
    assert!(v["room"]["est_tokens"].as_u64().unwrap() < 500, "{v}");
}

#[test]
fn run_refuses_a_blocked_host_and_reports() {
    let url = format!("file://{}/fixtures/pages/signin.html", root().display());
    let (out, _, code) = run(&[
        "run",
        "--goal",
        "show the products",
        "--recordings",
        "fixtures/raw",
        "--url",
        &url,
        "--json",
    ]);
    assert_eq!(code, 0);
    let v: serde_json::Value = serde_json::from_str(&out).expect("json");
    assert_eq!(v["status"], "done", "{out}");
    assert!(
        v["url"].as_str().unwrap().ends_with("products.html"),
        "{out}"
    );
    // the start page is held to the host policy too
    let (_, err, code) = run(&[
        "run",
        "--url",
        "https://bank.example/",
        "--recording",
        &recording("signin.json"),
        "--block-host",
        "bank.example",
        "--json",
    ]);
    assert_eq!(code, 1);
    assert!(
        err.contains("start page refused") && err.contains("blocked by policy"),
        "{err}"
    );
    // and so is any other start page on a blocked host
    let (out, err, code) = run(&[
        "run",
        "--url",
        "https://example.org/",
        "--recording",
        &recording("signin.json"),
        "--block-host",
        "example.org",
        "--json",
    ]);
    assert_eq!((code, out.is_empty()), (1, true));
    assert!(err.contains("start page refused"), "{err}");
    // while a blocked host that is not the start page leaves the session alone
    let (out, _, code) = run(&[
        "run",
        "--recording",
        &recording("signin.json"),
        "--block-host",
        "example.org",
        "--json",
    ]);
    assert_eq!(code, 0, "{out}");
}

#[test]
fn macro_needs_approval_then_runs() {
    let dir = std::env::temp_dir().join(format!("si-cli-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("macro.json");
    let approvals = dir.join("approvals.json");
    let (out, err, code) = run(&[
        "macro",
        "record",
        "signin",
        file.to_str().unwrap(),
        "--recording",
        &recording("signin.json"),
        "--step",
        "fill i2 hunter2",
        "--step",
        "click b1",
    ]);
    assert_eq!(code, 0, "{err}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["gated"], serde_json::json!(["credential", "commit"]));
    let (stdout, stderr, code) = run(&[
        "macro",
        "run",
        file.to_str().unwrap(),
        "--recording",
        &recording("signin.json"),
    ]);
    assert_eq!(code, 1, "stdout={stdout} stderr={stderr}");
    assert!(stdout.contains("needs approval"), "{stdout}");
    let (_, _, code) = run(&[
        "macro",
        "approve",
        file.to_str().unwrap(),
        "--approvals",
        approvals.to_str().unwrap(),
    ]);
    assert_eq!(code, 0);
    let (out, _, code) = run(&[
        "macro",
        "run",
        file.to_str().unwrap(),
        "--recording",
        &recording("signin.json"),
        "--approvals",
        approvals.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("completed"), "{out}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn serve_and_mcp_speak_their_protocols() {
    let mut child = Command::new(bin())
        .args(["serve", "--recording", &recording("signin.json")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let requests = concat!(
        "{\"id\":1,\"method\":\"act\",\"params\":{\"verb\":\"fill i2 hunter2\"}}\n",
        "{\"id\":2,\"method\":\"grant\",\"params\":{\"scope\":\"class:credential\",\"ttl\":2}}\n",
        "{\"id\":3,\"method\":\"act\",\"params\":{\"verb\":\"fill i2 hunter2\"}}\n",
        "{\"id\":4,\"method\":\"audit\"}\n",
        "not json\n"
    );
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(requests.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let lines: Vec<serde_json::Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).expect(l))
        .collect();
    assert_eq!(lines.len(), 5);
    assert!(lines[0]["result"]["outcome"]
        .as_str()
        .unwrap()
        .contains("needs_grant"));
    assert!(lines[2]["result"]["outcome"]
        .as_str()
        .unwrap()
        .starts_with("Room:"));
    assert_eq!(lines[3]["result"]["verified"], true);
    assert!(
        !text.contains("hunter2"),
        "the password leaked into the protocol output"
    );
    assert_eq!(lines[4]["ok"], false);

    let mut child = Command::new(bin())
        .args(["mcp", "--recording", &recording("signin.json")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let requests = concat!(
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"browser_act\",\"arguments\":{\"verb\":\"click b1\"}}}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"browser_grant\",\"arguments\":{}}}\n"
    );
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(requests.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let lines: Vec<serde_json::Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).expect(l))
        .collect();
    let tools: Vec<&str> = lines[0]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        tools,
        [
            "browser_room",
            "browser_act",
            "browser_read",
            "browser_run",
            "browser_status"
        ]
    );
    assert_eq!(
        lines[1]["result"]["isError"], true,
        "a refused commit is an error result"
    );
    assert_eq!(lines[2]["error"]["code"], -32602, "there is no grant tool");
}

#[test]
fn conformance_passes_on_the_fixtures() {
    let (out, _, code) = run(&["conformance"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("9 passed, 0 failed"), "{out}");
}

#[test]
fn usage_errors_exit_two() {
    let (_, err, code) = run(&["frobnicate"]);
    assert_eq!(code, 2);
    assert!(err.contains("unknown command"));
    let (_, err, code) = run(&["room", "--nope"]);
    assert_eq!(code, 2);
    assert!(err.contains("unknown flag --nope"));
}
