//! Print the room for a URL or a recording.
//! ```sh
//! SI_CHROME=... cargo run -p si-cdp --example room -- "sign in" https://example.org/
//! cargo run -p si-cdp --example room -- "sign in" --recording fixtures/raw/signin.json
//! ```
use si_page::{
    ingest,
    raw::RawPage,
    room::{self, RoomBudget},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (goal, rest) = (args.first().cloned(), &args[1..]);
    let raw = if let Some(i) = rest.iter().position(|a| a == "--recording") {
        RawPage::from_json(&serde_json::from_str(&std::fs::read_to_string(
            &rest[i + 1],
        )?)?)?
    } else {
        let mut browser = si_cdp::Browser::launch(&si_cdp::LaunchOptions::from_env())?;
        let mut page = browser.new_page()?;
        page.enable()?;
        page.navigate(
            rest.first()
                .ok_or("usage: room <goal> <url | --recording file>")?,
        )?;
        page.capture()?
    };
    let snapshot = ingest::build(&raw)?;
    let room = room::build(&snapshot, goal.as_deref(), None, &RoomBudget::default());
    print!("{}", room::render(&room));
    eprintln!("-- raw {} nodes -> kept {}; exits {}/{}; objects {}/{}; text {}/{} chars; room {} chars, ~{} tokens",
        snapshot.stats.raw_nodes, snapshot.stats.kept_nodes, room.stats.exits_shown, room.stats.exits_total,
        room.stats.objects_shown, room.stats.objects_total, room.stats.text_chars, room.stats.text_total_chars,
        room.stats.rendered_chars, room.stats.est_tokens);
    Ok(())
}
