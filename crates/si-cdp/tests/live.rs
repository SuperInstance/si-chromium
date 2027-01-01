//! The protocol client against a real browser.
//!
//! Set `SI_CHROME` to a Chrome or Chromium binary to run these; without it
//! every test reports an honest skip and the suite still passes.

use si_cdp::{Browser, LaunchOptions, Page};
use si_page::{
    ingest,
    room::{self, RoomBudget},
    Role, Trust, Value,
};

fn chrome() -> Option<std::path::PathBuf> {
    std::env::var_os("SI_CHROME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.exists())
}

fn page_url(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/pages")
        .join(name);
    format!("file://{}", std::fs::canonicalize(path).unwrap().display())
}

struct Live {
    _browser: Browser,
    page: Page,
}

fn live() -> Option<Live> {
    let binary = chrome()?;
    let mut browser = Browser::launch(&LaunchOptions {
        binary: Some(binary),
        ..LaunchOptions::default()
    })
    .expect("launch");
    let mut page = browser.new_page().expect("page");
    page.enable().expect("enable");
    Some(Live {
        _browser: browser,
        page,
    })
}

fn backend_of(snap: &si_page::PageSnapshot, role: Role, name: &str) -> u32 {
    snap.nodes
        .iter()
        .find(|n| n.role == role && n.name == name)
        .and_then(|n| n.backend)
        .unwrap_or_else(|| panic!("no {role:?} named {name:?}"))
}

#[test]
fn signin_page_redacts_credentials_and_ranks_exits() {
    let Some(mut live) = live() else {
        eprintln!("skip: set SI_CHROME to run live tests");
        return;
    };
    live.page
        .navigate(&page_url("signin.html"))
        .expect("navigate");
    let snap = ingest::build(&live.page.capture().expect("capture")).expect("ingest");
    assert_eq!(snap.stats.credential_fields, 2);
    let password: Vec<_> = snap.nodes.iter().filter(|n| n.name == "Password").collect();
    assert_eq!(password.len(), 1);
    assert!(password[0].credential);
    assert_eq!(password[0].value, Value::Redacted);
    let text = room::render(&room::build(
        &snap,
        Some("reset a forgotten password"),
        None,
        &RoomBudget::default(),
    ));
    assert!(
        text.contains("i2 textbox \"Password\" [credential: value hidden; filling needs a grant]"),
        "{text}"
    );
    let room = room::build(
        &snap,
        Some("reset a forgotten password"),
        None,
        &RoomBudget::default(),
    );
    assert_eq!(room.exits[0].name, "Forgot your password?");
    assert!(
        room.stats.est_tokens < 400,
        "{} tokens estimated for the sign-in room",
        room.stats.est_tokens
    );
}

#[test]
fn click_fill_select_and_press_reach_the_page() {
    let Some(mut live) = live() else {
        eprintln!("skip: set SI_CHROME to run live tests");
        return;
    };
    live.page
        .navigate(&page_url("signin.html"))
        .expect("navigate");
    let snap = ingest::build(&live.page.capture().expect("capture")).expect("ingest");
    live.page
        .fill(
            backend_of(&snap, Role::TextBox, "Username or email address"),
            "ada@example.org",
        )
        .expect("fill");
    live.page
        .fill(backend_of(&snap, Role::TextBox, "Password"), "hunter2")
        .expect("fill password");
    assert!(
        live.page
            .select(backend_of(&snap, Role::ComboBox, "Region"), "europe")
            .expect("select"),
        "option matching ignores case"
    );
    assert!(
        !live
            .page
            .select(backend_of(&snap, Role::ComboBox, "Region"), "Atlantis")
            .expect("select"),
        "unknown option"
    );
    live.page
        .click(backend_of(&snap, Role::CheckBox, "Keep me signed in"))
        .expect("click checkbox");
    let values = live.page.evaluate("(async () => [document.getElementById('user').value, document.getElementById('pass').value, document.getElementById('region').value, document.querySelector('[name=remember]').checked])()").expect("values");
    assert_eq!(
        values,
        serde_json::json!(["ada@example.org", "hunter2", "eu", false])
    );
    live.page.press("Tab").expect("press");
    let focused = live
        .page
        .evaluate("document.activeElement.id")
        .expect("focus");
    assert_ne!(
        focused,
        serde_json::json!("remember"),
        "Tab moves focus off the checkbox"
    );
}

#[test]
fn clicking_a_link_navigates_and_history_works() {
    let Some(mut live) = live() else {
        eprintln!("skip: set SI_CHROME to run live tests");
        return;
    };
    live.page
        .navigate(&page_url("signin.html"))
        .expect("navigate");
    let snap = ingest::build(&live.page.capture().expect("capture")).expect("ingest");
    live.page
        .click(backend_of(&snap, Role::Link, "Forgot your password?"))
        .expect("click link");
    assert!(
        live.page.url().expect("url").ends_with("reset.html"),
        "{}",
        live.page.url().unwrap()
    );
    assert_eq!(
        live.page.title().expect("title"),
        "Reset your password · Example Accounts"
    );
    live.page.back().expect("back");
    assert!(live.page.url().expect("url").ends_with("signin.html"));
    live.page.forward().expect("forward");
    assert!(live.page.url().expect("url").ends_with("reset.html"));
    live.page.reload().expect("reload");
    assert!(live.page.url().expect("url").ends_with("reset.html"));
    assert!(live.page.forward().is_err(), "nothing to go forward to");
}

#[test]
fn frames_are_trust_classified() {
    let Some(mut live) = live() else {
        eprintln!("skip: set SI_CHROME to run live tests");
        return;
    };
    live.page
        .navigate(&page_url("frames.html"))
        .expect("navigate");
    let snap = ingest::build(&live.page.capture().expect("capture")).expect("ingest");
    let trusts: Vec<Trust> = snap.frames.iter().map(|f| f.trust).collect();
    assert_eq!(trusts.first(), Some(&Trust::Main), "{trusts:?}");
    assert!(
        trusts.contains(&Trust::SameOrigin),
        "same-origin child frame missing: {trusts:?}"
    );
    assert!(
        trusts.contains(&Trust::CrossOrigin),
        "opaque data frame missing: {trusts:?}"
    );
    // Chromium 156 on this Thor omitted the sandboxed file iframe from
    // Page.getFrameTree. A data frame must stay cross-origin either way.
    let data = snap
        .frames
        .iter()
        .find(|f| f.url.starts_with("data:"))
        .expect("data frame");
    assert_eq!(data.trust, Trust::CrossOrigin, "{data:?}");
    if let Some(sandboxed) = snap.frames.iter().find(|f| f.trust == Trust::Sandboxed) {
        assert!(
            sandboxed.url.contains("child.html"),
            "sandboxed frame should be the sandboxed child, got {sandboxed:?}"
        );
    }
    assert_eq!(
        snap.stats.credential_fields, 1,
        "password inside the shadow root"
    );
    let shadow: Vec<_> = snap
        .nodes
        .iter()
        .filter(|n| n.name == "Shadow link")
        .collect();
    assert_eq!(shadow.len(), 1);
    let dialog_button = snap
        .nodes
        .iter()
        .find(|n| n.role == Role::Button && n.name == "Close")
        .expect("dialog button");
    assert!(snap.in_dialog(dialog_button.id));
}

#[test]
fn text_of_a_node_and_stale_nodes() {
    let Some(mut live) = live() else {
        eprintln!("skip: set SI_CHROME to run live tests");
        return;
    };
    live.page
        .navigate(&page_url("signin.html"))
        .expect("navigate");
    let snap = ingest::build(&live.page.capture().expect("capture")).expect("ingest");
    let alert = snap
        .nodes
        .iter()
        .find(|n| n.role == Role::Alert)
        .expect("alert")
        .backend
        .expect("backend");
    let text = live.page.text_of(alert, 500).expect("text");
    assert!(text.contains("Too many attempts"), "{text}");
    assert!(live.page.click(9_999_999).is_err(), "no such node");
    assert!(live.page.forward().is_err(), "nothing to go forward to");
}
