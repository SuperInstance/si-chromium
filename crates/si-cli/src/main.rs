//! `si-browser`: the command-line tool.
//!
//! ```text
//! si-browser room  [--goal TEXT] (--url URL | --recording FILE | --recordings DIR) [--json]
//! si-browser record <out-dir> <url>...
//! si-browser run   [--goal TEXT] [--decider heuristic|http://host:port|scripted:FILE] [--max-steps N]
//!                  [--policy standard|permissive|FILE] [--allow CLASS]... [--block-host HOST]...
//!                  (--url URL | --recording FILE | --recordings DIR) [--audit FILE] [--json]
//! si-browser macro record <name> <out.json> --url URL --step "fill i1 x" --step "click b1"
//! si-browser macro run    <file.json> [--arg k=v]... [--approvals FILE] (--url URL | --recording FILE)
//! si-browser macro approve <file.json> [--approvals FILE]
//! si-browser bench  (--recordings DIR | FILE...) [--goal TEXT] [--json]
//! si-browser serve  (--url URL | --recordings DIR | --recording FILE) [--policy ...] [--allow CLASS]...
//! si-browser mcp    (--url URL | --recordings DIR) [--allow CLASS]... [--decider ...]
//! si-browser conformance [--fixtures DIR]
//! ```
//!
//! Set `SI_CHROME` to a Chrome or Chromium binary for anything live.

mod args;
mod wire;

use args::{print_json, Args};
use serde_json::json;
use si_browser::decider::{BoxDecider, Decider};
use si_browser::gate::{Policy, Scope};
use si_browser::macro_lang::{ApprovalStore, Macro};
use si_browser::session::Outcome;
use si_browser::verb::{Class, Verb};
use si_browser::Session;
use si_cdp::{AnyTransport, LaunchOptions, TransportOptions};
use std::io::BufRead;
use std::path::{Path, PathBuf};

const USAGE: &str = "si-browser — an agent browser with a capability gate

  room   [--goal TEXT] (--url URL | --recording FILE | --recordings DIR) [--json]
         Show a page as a room.
  record <out-dir> <url>...
         Record pages through a live browser (needs SI_CHROME).
  run    [--goal TEXT] [--decider heuristic|http://host:port|scripted:FILE] [--model NAME]
         [--max-steps N] [--policy standard|permissive|FILE] [--allow CLASS]... [--block-host HOST]...
         (--url URL | --recording FILE | --recordings DIR) [--macros DIR] [--approvals FILE] [--audit FILE] [--json]
         Let a decider drive the session.
  macro  record <name> <out.json> --url URL --step VERB...   Record a macro from verbs.
         run <file.json> [--arg k=v]... [--approvals FILE]    Replay a macro.
         approve <file.json> [--approvals FILE]               Approve a macro's gated steps.
         list [DIR]                                           List macros and their gated classes.
  bench  (--recordings DIR | FILE...) [--goal TEXT] [--json]  Measure rooms against raw pages.
  serve  (...)                                                Newline-JSON protocol on stdio.
  mcp    (...)                                                MCP server on stdio.
  conformance [--fixtures DIR]                                Self-checks; exit 1 on failure.

Transport flags: --url URL (live browser, or a start page for --recordings),
  --recording FILE (one recorded page, no browser), --recordings DIR,
  --chrome PATH, --chrome-args \"--flags\".
Gate flags: --policy standard|permissive|FILE, --allow CLASS (read, navigate,
  interact, credential, commit, download), --block-host HOST, --allow-host HOST,
  --max-steps N.
Output: text by default, JSON with --json. Errors go to stderr as JSON; exit 1.
";

fn fail(message: impl std::fmt::Display) -> ! {
    let text = message.to_string();
    eprintln!("{}", json!({ "error": text }));
    // a typo on the command line is a usage error (exit 2), not a failure
    if text.starts_with("unknown flag")
        || text.starts_with("unknown command")
        || text.starts_with("usage")
        || text.starts_with("unknown decider")
    {
        std::process::exit(2);
    }
    std::process::exit(1);
}

fn usage_error(message: &str) -> ! {
    eprintln!("{}", json!({ "error": message, "usage": USAGE }));
    std::process::exit(2);
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    match argv.first().map(String::as_str) {
        None | Some("help") | Some("--help") | Some("-h") => {
            print!("{USAGE}");
            if argv.is_empty() {
                std::process::exit(2);
            }
        }
        Some(cmd) => {
            let args = Args::parse(&argv[1..]);
            let result = match cmd {
                "room" => room(&args),
                "record" => record(&args),
                "run" => run(&args),
                "macro" => macro_cmd(&args),
                "bench" => bench(&args),
                "serve" => wire::serve(&args),
                "mcp" => wire::mcp(&args),
                "conformance" => conformance(&args),
                other => usage_error(&format!("unknown command `{other}`")),
            };
            if let Err(e) = result {
                fail(e);
            }
        }
    }
}

type CliResult = Result<(), String>;

const TRANSPORT_FLAGS: &[&str] = &["url", "recording", "recordings", "chrome", "chrome-args"];

fn transport_opts(args: &Args) -> TransportOptions {
    let mut launch = LaunchOptions::from_env();
    if let Some(c) = args.get("chrome") {
        launch.binary = Some(PathBuf::from(c));
    }
    if let Some(c) = args.get("chrome-args") {
        launch.extra_args = c.split_whitespace().map(str::to_owned).collect();
    }
    TransportOptions {
        recording: args.get("recording").map(PathBuf::from),
        recordings_dir: args.get("recordings").map(PathBuf::from),
        url: args.get("url").map(str::to_owned),
        launch,
    }
}

fn parse_policy(args: &Args) -> Result<Policy, String> {
    let mut policy = match args.get("policy") {
        None | Some("standard") => Policy::standard(),
        Some("permissive") => Policy::permissive(),
        Some(path) => {
            let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
            serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))?
        }
    };
    for c in args.all("allow") {
        let class = Class::parse(c).ok_or_else(|| {
            format!(
                "--allow {c}: not a class (read, navigate, interact, credential, commit, download)"
            )
        })?;
        policy.allowed.insert(class);
        policy.blocked.remove(&class);
    }
    for h in args.all("block-host") {
        policy.blocked_hosts.push(h.to_owned());
    }
    for h in args.all("allow-host") {
        policy.allowed_hosts.push(h.to_owned());
    }
    if let Some(n) = args.get("max-steps") {
        policy.max_steps = n.parse().map_err(|_| "--max-steps needs a number")?;
    }
    Ok(policy)
}

fn load_macros(args: &Args) -> Result<(Vec<Macro>, ApprovalStore), String> {
    let mut macros = Vec::new();
    if let Some(dir) = args.get("macros") {
        let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
            .map_err(|e| format!("{dir}: {e}"))?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .collect();
        paths.sort();
        for p in paths {
            macros.push(Macro::load(&p)?);
        }
    }
    let approvals = match args.get("approvals") {
        Some(f) => ApprovalStore::load(Path::new(f)),
        None => ApprovalStore::default(),
    };
    Ok((macros, approvals))
}

fn save_approvals(args: &Args, store: &ApprovalStore) -> Result<(), String> {
    if let Some(f) = args.get("approvals") {
        store.save(Path::new(f)).map_err(|e| format!("{f}: {e}"))?;
    }
    Ok(())
}

fn parse_scope(s: &str) -> Result<Scope, String> {
    match s.split_once(':') {
        Some(("class", c)) => Class::parse(c)
            .map(Scope::Class)
            .ok_or_else(|| format!("unknown class {c}")),
        Some(("target", t)) => Ok(Scope::Target(t.to_owned())),
        _ => Class::parse(s)
            .map(Scope::Class)
            .ok_or_else(|| format!("scope must be class:NAME or target:ID, not {s}")),
    }
}

fn make_decider(args: &Args) -> Result<BoxDecider, String> {
    let (macros, _) = load_macros(args)?;
    let inner: Box<dyn Decider> = match args.get("decider").unwrap_or("heuristic") {
        "heuristic" => Box::new(si_browser::decider::HeuristicDecider),
        d if d.starts_with("http://") => Box::new(si_browser::decider::HttpDecider::new(
            d,
            args.get("model").unwrap_or("local"),
        )),
        d if let Some(path) = d.strip_prefix("scripted:") => {
            let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
            let lines: Vec<&str> = text
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .collect();
            Box::new(si_browser::decider::ScriptedDecider::from_lines(&lines))
        }
        other => {
            return Err(format!(
                "--decider {other}: use heuristic, http://host:port or scripted:FILE"
            ))
        }
    };
    Ok(si_browser::decider::CascadeDecider::boxed(macros, inner))
}

fn open_session(args: &Args, goal: Option<String>) -> Result<Session<AnyTransport>, String> {
    let policy = parse_policy(args)?;
    let transport = AnyTransport::open(&transport_opts(args))?;
    let (macros, approvals) = load_macros(args)?;
    let mut session = Session::new(transport, policy, goal).map_err(|e| e.to_string())?;
    // the page the session opens on is held to the same host policy as
    // every later navigation; opening a local file is the operator's
    // explicit choice and admits `file:` for the session
    if si_page::url::parse(&session.snapshot().url).scheme == "file" {
        session.policy.allowed_schemes.push("file".into());
    }
    session
        .policy
        .check_url(&session.snapshot().url)
        .map_err(|e| format!("start page refused: {e}"))?;
    session.macros = macros;
    session.approvals = approvals;
    Ok(session)
}

fn room(args: &Args) -> CliResult {
    let mut known = TRANSPORT_FLAGS.to_vec();
    known.extend(["goal", "json", "budget-exits", "budget-text"]);
    args.check(&known)?;
    let goal = args.get("goal").map(str::to_owned);
    let mut session = open_session(args, goal)?;
    if args.has("budget-exits") || args.has("budget-text") {
        let mut budget = session.budget;
        if let Some(n) = args.get("budget-exits") {
            budget.max_exits = n.parse().map_err(|_| "--budget-exits needs a number")?;
        }
        if let Some(n) = args.get("budget-text") {
            budget.max_text_chars = n.parse().map_err(|_| "--budget-text needs a number")?;
        }
        session.set_budget(budget);
    }
    let text = si_page::room::render(session.room());
    if args.has("json") {
        print_json(&json!({
            "text": text,
            "url": session.snapshot().url,
            "title": session.snapshot().title,
            "snapshot": {
                "raw_nodes": session.snapshot().stats.raw_nodes,
                "kept_nodes": session.snapshot().stats.kept_nodes,
                "credential_fields": session.snapshot().stats.credential_fields,
                "redactions": session.snapshot().stats.redactions,
                "frames": session.snapshot().frames.iter().map(|f| json!({"trust": f.trust, "origin": f.origin, "url": f.url})).collect::<Vec<_>>(),
            },
            "room": {
                "exits_shown": session.room().stats.exits_shown,
                "exits_total": session.room().stats.exits_total,
                "objects_shown": session.room().stats.objects_shown,
                "objects_total": session.room().stats.objects_total,
                "text_chars": session.room().stats.text_chars,
                "text_total_chars": session.room().stats.text_total_chars,
                "rendered_chars": session.room().stats.rendered_chars,
                "est_tokens": session.room().stats.est_tokens,
            },
            "exits": session.room().exits.iter().map(|e| json!({"id": e.id, "name": e.name, "url": e.url, "rank": e.rank, "region": e.region.label(), "external": e.external})).collect::<Vec<_>>(),
        }));
    } else {
        print!("{text}");
        eprintln!(
            "-- raw {} nodes -> kept {}; room {} chars, ~{} tokens (estimate)",
            session.snapshot().stats.raw_nodes,
            session.snapshot().stats.kept_nodes,
            session.room().stats.rendered_chars,
            session.room().stats.est_tokens
        );
    }
    Ok(())
}

fn record(args: &Args) -> CliResult {
    args.check(&["chrome", "chrome-args"])?;
    let (out_dir, urls) = match (args.positional.first(), args.positional.len()) {
        (Some(dir), n) if n >= 2 => (PathBuf::from(dir), args.positional[1..].to_vec()),
        _ => return Err("usage: si-browser record <out-dir> <url>...".into()),
    };
    std::fs::create_dir_all(&out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    let mut launch = LaunchOptions::from_env();
    if let Some(c) = args.get("chrome") {
        launch.binary = Some(PathBuf::from(c));
    }
    let mut browser = si_cdp::Browser::launch(&launch).map_err(|e| e.to_string())?;
    let mut page = browser.new_page().map_err(|e| e.to_string())?;
    page.enable().map_err(|e| e.to_string())?;
    let mut written = Vec::new();
    for url in &urls {
        page.navigate(url).map_err(|e| e.to_string())?;
        let recording = page.recording().map_err(|e| e.to_string())?;
        let p = si_page::url::parse(url);
        let mut slug = if p.host.is_empty() {
            "page".to_owned()
        } else {
            p.host.clone()
        };
        slug.push_str(
            &p.path
                .replace('/', "_")
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .take(60)
                .collect::<String>(),
        );
        if slug.ends_with('_') {
            slug.pop();
        }
        let path = out_dir.join(format!("{slug}.json"));
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&recording).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        written.push(path.to_string_lossy().to_string());
    }
    print_json(&json!({ "recorded": written, "browser": browser.version.browser }));
    Ok(())
}

fn run(args: &Args) -> CliResult {
    let mut known = TRANSPORT_FLAGS.to_vec();
    known.extend([
        "goal",
        "decider",
        "model",
        "json",
        "audit",
        "verbose",
        "macros",
        "approvals",
        "policy",
        "allow",
        "block-host",
        "allow-host",
        "max-steps",
    ]);
    args.check(&known)?;
    let goal = args.get("goal").map(str::to_owned);
    let max_steps = args
        .get("max-steps")
        .map(|n| n.parse::<usize>())
        .transpose()
        .map_err(|_| "--max-steps needs a number")?;
    let mut session = open_session(args, goal)?;
    if args.has("verbose") {
        eprintln!("{}", si_page::room::render(session.room()));
    }
    let mut decider = make_decider(args)?;
    let report = session
        .run(decider.as_mut(), max_steps)
        .map_err(|e| e.to_string())?;
    if let Some(path) = args.get("audit") {
        std::fs::write(path, format!("{}\n", session.audit().to_jsonl()))
            .map_err(|e| e.to_string())?;
    }
    let mut report_json = serde_json::to_value(&report).map_err(|e| e.to_string())?;
    report_json["decider"] = json!(decider.name());
    report_json["audit_records"] = json!(session.audit().len());
    report_json["gate"] = json!(session.stats());
    if args.has("json") {
        print_json(&report_json);
    } else {
        println!(
            "status: {}  steps: {}  url: {}",
            report.status, report.steps, report.url
        );
        if let Some(s) = &report.summary {
            println!("summary: {s}");
        }
        if let Some((c, why)) = &report.need_grant {
            println!("needs grant: {c} ({why})");
        }
        if let Some(e) = &report.error {
            println!("error: {e}");
        }
        for r in &report.refused {
            println!("refused: {r}");
        }
        println!(
            "tokens (estimate): {}  audit head: {}",
            report.tokens_est,
            &report.audit_head[..16]
        );
    }
    Ok(())
}

fn macro_cmd(args: &Args) -> CliResult {
    match args.positional.first().map(String::as_str) {
        Some("record") => {
            let mut known = TRANSPORT_FLAGS.to_vec();
            known.extend(["step", "arg"]);
            args.check(&known)?;
            let name = args
                .positional
                .get(1)
                .ok_or("usage: macro record <name> <out.json> --url URL --step VERB...")?
                .clone();
            let out = args
                .positional
                .get(2)
                .ok_or("usage: macro record <name> <out.json> --url URL --step VERB...")?
                .clone();
            let steps = args.all("step");
            if steps.is_empty() {
                return Err("macro record needs at least one --step".into());
            }
            // recording runs under the permissive policy: the operator is
            // present, and the recorded steps carry their classes
            let mut rec_args = args.flags_only();
            rec_args.set_flag("policy", "permissive");
            let mut session = open_session(&rec_args, None)?;
            session.record_start();
            for step in steps {
                let verb = Verb::parse(step).map_err(|e| e.to_string())?;
                if let Outcome::Refused { reason, .. } | Outcome::Failed { error: reason, .. } =
                    session.act(verb).map_err(|e| e.to_string())?
                {
                    return Err(format!("step `{step}` failed while recording: {reason}"));
                }
            }
            let recorded = session.record_stop().unwrap_or_default();
            let start = transport_opts(args)
                .url
                .clone()
                .or_else(|| session.snapshot().url.lines().next().map(str::to_owned))
                .unwrap_or_default();
            let m = Macro::compile(&name, &start, recorded);
            m.save(Path::new(&out)).map_err(|e| e.to_string())?;
            print_json(
                &json!({ "name": m.name, "steps": m.steps.len(), "gated": m.gated_classes().iter().map(|c| c.as_str()).collect::<Vec<_>>(), "hash": m.hash, "file": out }),
            );
            Ok(())
        }
        Some("run") => {
            let file = args
                .positional
                .get(1)
                .ok_or("usage: macro run <file.json>")?
                .clone();
            let m = Macro::load(Path::new(&file))?;
            let mut known = TRANSPORT_FLAGS.to_vec();
            known.extend([
                "arg",
                "approvals",
                "json",
                "policy",
                "allow",
                "block-host",
                "allow-host",
            ]);
            args.check(&known)?;
            let mut session = open_session(args, None)?;
            let mut macro_args = std::collections::BTreeMap::new();
            for a in args.all("arg") {
                let (k, v) = a
                    .split_once('=')
                    .ok_or_else(|| format!("--arg {a}: expected k=v"))?;
                macro_args.insert(k.to_owned(), v.to_owned());
            }
            let approvals = match args.get("approvals") {
                Some(f) => ApprovalStore::load(Path::new(f)),
                None => session.approvals.clone(),
            };
            let result = session
                .run_macro(&m, &approvals, &macro_args)
                .map_err(|e| e.to_string())?;
            if args.has("json") {
                print_json(&serde_json::to_value(&result).map_err(|e| e.to_string())?);
            } else {
                println!(
                    "{}",
                    if result.completed {
                        format!("macro {} completed ({} steps)", result.name, result.steps)
                    } else {
                        format!(
                            "macro {} stopped at step {:?}: {}",
                            result.name,
                            result.failed_at.map(|i| i + 1),
                            result.reason.unwrap_or_default()
                        )
                    }
                );
            }
            if !result.completed {
                std::process::exit(1);
            }
            Ok(())
        }
        Some("approve") => {
            let file = args
                .positional
                .get(1)
                .ok_or("usage: macro approve <file.json> [--approvals FILE]")?;
            let m = Macro::load(Path::new(file))?;
            let mut store = match args.get("approvals") {
                Some(f) => ApprovalStore::load(Path::new(f)),
                None => ApprovalStore::default(),
            };
            store.approve(&m);
            save_approvals(args, &store)?;
            print_json(
                &json!({ "approved": m.name, "gated": m.gated_classes().iter().map(|c| c.as_str()).collect::<Vec<_>>(), "hash": m.hash, "store": args.get("approvals").unwrap_or("(in memory only; pass --approvals FILE to persist)") }),
            );
            Ok(())
        }
        Some("list") => {
            let dir = args.positional.get(1).map(String::as_str).unwrap_or(".");
            let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
                .map_err(|e| format!("{dir}: {e}"))?
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "json"))
                .collect();
            paths.sort();
            let mut rows = Vec::new();
            for p in paths {
                match Macro::load(&p) {
                    Ok(m) => rows.push(json!({ "name": m.name, "steps": m.steps.len(), "gated": m.gated_classes().iter().map(|c| c.as_str()).collect::<Vec<_>>(), "start": m.start_url_prefix, "hash": m.hash[..16].to_string() })),
                    Err(e) => rows.push(json!({ "file": p.to_string_lossy(), "error": e })),
                }
            }
            print_json(&json!(rows));
            Ok(())
        }
        _ => usage_error("usage: si-browser macro record|run|approve|list ..."),
    }
}

fn bench(args: &Args) -> CliResult {
    args.check(&["recordings", "goal", "json"])?;
    let mut paths: Vec<PathBuf> = args.positional.iter().map(PathBuf::from).collect();
    if let Some(dir) = args.get("recordings") {
        let mut more: Vec<PathBuf> = std::fs::read_dir(dir)
            .map_err(|e| format!("{dir}: {e}"))?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .collect();
        paths.append(&mut more);
    }
    paths.sort();
    if paths.is_empty() {
        return Err("bench needs --recordings DIR or recording files".into());
    }
    let goal = args.get("goal");
    let mut rows = Vec::new();
    let (mut raw_bytes, mut room_chars, mut raw_nodes, mut kept) = (0usize, 0usize, 0usize, 0usize);
    for p in &paths {
        let text = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
        let src = si_cdp::RecordingSource::from_json_text(&text)
            .map_err(|e| format!("{}: {e}", p.display()))?;
        let room = si_page::room::build(
            &src.snapshot,
            goal,
            None,
            &si_page::room::RoomBudget::default(),
        );
        raw_bytes += text.len();
        room_chars += room.stats.rendered_chars;
        raw_nodes += src.snapshot.stats.raw_nodes;
        kept += src.snapshot.stats.kept_nodes;
        rows.push(json!({
            "page": p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
            "url": src.snapshot.url,
            "raw_nodes": src.snapshot.stats.raw_nodes,
            "kept_nodes": src.snapshot.stats.kept_nodes,
            "raw_json_bytes": text.len(),
            "ax_json_bytes": serde_json::to_string(&src.recording["ax"]).map(|s| s.len()).unwrap_or(0),
            "exits": room.stats.exits_total,
            "objects": room.stats.objects_total,
            "text_chars": room.stats.text_total_chars,
            "room_chars": room.stats.rendered_chars,
            "est_tokens": room.stats.est_tokens,
            "credentials": src.snapshot.stats.credential_fields,
            "frames": src.snapshot.frames.len(),
        }));
    }
    let summary = json!({
        "pages": rows.len(),
        "raw_nodes": raw_nodes,
        "kept_nodes": kept,
        "raw_json_bytes": raw_bytes,
        "room_chars": room_chars,
        "est_tokens_total": room_chars / 4,
        "raw_bytes_per_room_char": if room_chars > 0 { raw_bytes as f64 / room_chars as f64 } else { 0.0 },
        "note": "est_tokens = room characters / 4; measure with a real tokenizer for decisions",
    });
    if args.has("json") {
        print_json(&json!({ "pages": rows, "summary": summary }));
        return Ok(());
    }
    println!(
        "{:<14} {:>9} {:>10} {:>9} {:>9} {:>7} {:>7}",
        "page", "raw nodes", "kept", "AX bytes", "room chars", "~tokens", "frames"
    );
    for r in &rows {
        println!(
            "{:<14} {:>9} {:>10} {:>9} {:>9} {:>7} {:>7}",
            r["page"].as_str().unwrap_or(""),
            r["raw_nodes"],
            r["kept_nodes"],
            r["ax_json_bytes"],
            r["room_chars"],
            r["est_tokens"],
            r["frames"]
        );
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&summary).unwrap_or_default()
    );
    Ok(())
}

fn conformance(args: &Args) -> CliResult {
    args.check(&["fixtures", "json"])?;
    let dir = PathBuf::from(args.get("fixtures").unwrap_or("fixtures/raw"));
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    paths.sort();
    let mut checks: Vec<serde_json::Value> = Vec::new();
    let mut pass = 0;
    let mut fail_count = 0;
    let mut check = |id: &str, ok: bool, detail: String| {
        if ok {
            pass += 1;
        } else {
            fail_count += 1;
        }
        checks.push(json!({ "id": id, "pass": ok, "detail": detail }));
    };
    // C1: every fixture ingests, and the mock browser serves the same snapshot
    for p in &paths {
        let text = std::fs::read_to_string(p).map_err(|e| e.to_string())?;
        let v: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))?;
        let direct = si_cdp::RecordingSource::from_json(v.clone());
        let name = p
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        match direct {
            Ok(d) => {
                let mock = si_cdp::mock::MockBrowser::start_one(v).map_err(|e| e.to_string())?;
                let same = (|| -> Result<bool, String> {
                    let mut browser =
                        si_cdp::Browser::connect(&mock.url).map_err(|e| e.to_string())?;
                    let mut page = browser.new_page().map_err(|e| e.to_string())?;
                    page.enable().map_err(|e| e.to_string())?;
                    page.navigate(&d.snapshot.url).map_err(|e| e.to_string())?;
                    let wire = si_page::ingest::build(&page.capture().map_err(|e| e.to_string())?)
                        .map_err(|e| e.to_string())?;
                    Ok(wire == d.snapshot)
                })();
                check(
                    &format!("C1 {name}"),
                    same.unwrap_or(false),
                    format!(
                        "{} raw nodes, {} credentials",
                        d.snapshot.stats.raw_nodes, d.snapshot.stats.credential_fields
                    ),
                );
            }
            Err(e) => check(&format!("C1 {name}"), false, e),
        }
    }
    // C2: the gate's order
    {
        use si_browser::gate::{Decision, Gate};
        let policy = Policy::standard();
        let mut gate = Gate::new();
        let ok = gate.check(Class::Commit, Some("b1"), &policy)
            == Decision::NeedGrant(Class::Commit)
            && gate.check(Class::Read, None, &policy) == Decision::Allow
            && gate.abort("test").is_ok()
            && gate.check(Class::Navigate, None, &policy) == Decision::Latched("test".into())
            && gate.check(Class::Read, None, &policy) == Decision::Allow
            && gate.clear_abort();
        check(
            "C2 gate order (need grant, allow read, latch, read still allowed)",
            ok,
            String::new(),
        );
    }
    // C3: a credential never reaches the audit log
    {
        let transport = AnyTransport::open(&TransportOptions {
            recording: Some(dir.join("signin.json")),
            ..Default::default()
        })
        .map_err(|e| e.to_string())?;
        let mut session =
            Session::new(transport, Policy::permissive(), None).map_err(|e| e.to_string())?;
        session
            .act(Verb::parse("fill i2 hunter2").unwrap())
            .map_err(|e| e.to_string())?;
        let log = session.audit().to_jsonl();
        let ok = !log.contains("hunter2")
            && log.contains("[redacted, 7 chars]")
            && session.audit().verify().is_ok();
        check(
            "C3 credential value stays out of the audit chain",
            ok,
            String::new(),
        );
    }
    // C4: tampering is detected
    {
        let mut log = si_browser::AuditLog::new();
        log.record("look", "read", "allowed", None, "https://x/");
        let mut copy = log.clone();
        copy.records_mut()[0].verb = "click b1".into();
        check(
            "C4 an edited audit record fails verification",
            log.verify().is_ok() && copy.verify().is_err(),
            String::new(),
        );
    }
    let report =
        json!({ "pass": pass, "fail": fail_count, "checks": checks, "fixtures": paths.len() });
    if args.has("json") {
        print_json(&report);
    } else {
        for c in &checks {
            println!(
                "[{}] {} {}",
                if c["pass"].as_bool().unwrap_or(false) {
                    "PASS"
                } else {
                    "FAIL"
                },
                c["id"].as_str().unwrap_or(""),
                c["detail"].as_str().unwrap_or("")
            );
        }
        println!("{} passed, {} failed", pass, fail_count);
    }
    if fail_count > 0 {
        std::process::exit(1);
    }
    Ok(())
}

/// Read lines from a reader; used by the wire servers.
pub fn read_lines<R: BufRead>(reader: R) -> impl Iterator<Item = String> {
    reader.lines().map_while(Result::ok)
}
