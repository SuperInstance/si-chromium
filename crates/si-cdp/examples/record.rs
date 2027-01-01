//! Record pages through a live browser into the fixture format.
//!
//! ```sh
//! SI_CHROME=/path/to/chrome cargo run -p si-cdp --example record -- fixtures/raw fixtures/pages/signin.html https://example.org/
//! ```
use si_cdp::{Browser, LaunchOptions};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("usage: record <output-dir> <file-or-url>...");
        std::process::exit(2);
    }
    let out_dir = std::path::PathBuf::from(&args[0]);
    std::fs::create_dir_all(&out_dir)?;
    let mut browser = Browser::launch(&LaunchOptions::from_env())?;
    println!("browser: {}", browser.version.browser);
    let mut page = browser.new_page()?;
    page.enable()?;
    for input in &args[1..] {
        let url = if input.contains("://") {
            input.clone()
        } else {
            format!("file://{}", std::fs::canonicalize(input)?.display())
        };
        page.navigate(&url)?;
        let recording = page.recording()?;
        let name = std::path::Path::new(input)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "page".into())
            .replace(
                |c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_',
                "_",
            );
        let path = out_dir.join(format!("{name}.json"));
        std::fs::write(&path, serde_json::to_string_pretty(&recording)?)?;
        let raw = si_page::raw::RawPage::from_json(&recording)?;
        let snap = si_page::ingest::build(&raw)?;
        println!(
            "{}: {} raw nodes -> {} kept, {} credential fields, {} redactions, {} frames ({:?}) -> {}",
            path.display(),
            snap.stats.raw_nodes,
            snap.stats.kept_nodes,
            snap.stats.credential_fields,
            snap.stats.redactions,
            snap.frames.len(),
            snap.frames.iter().map(|f| f.trust).collect::<Vec<_>>(),
            url
        );
    }
    Ok(())
}
