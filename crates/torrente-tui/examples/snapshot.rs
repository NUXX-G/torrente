//! Renders the interface of a running Torrente instance to text and SVG.
//!
//! `cargo run -p torrente-tui --example snapshot -- <out.svg> [width height lang tab]`

use std::sync::Arc;

use torrente_core::config::{Config, Language};
use torrente_core::ipc::IpcClient;
use torrente_core::Paths;
use torrente_tui::app::Tab;
use torrente_tui::{new_app, snapshot, TuiOptions};

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out = args.get(1).cloned().unwrap_or_else(|| "screen.svg".into());
    let w: u16 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(120);
    let h: u16 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(34);
    let lang = match args.get(4).map(String::as_str) {
        Some("es") => Language::Es,
        _ => Language::En,
    };
    let tab = args
        .get(5)
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(1);
    let paths = Paths::discover().expect("paths");
    let client = IpcClient::connect(&paths).expect("Torrente must be running");
    let mut opts = TuiOptions::from_config(&Config::default(), false);
    opts.language = lang;
    let mut app = new_app(Arc::new(client), &opts);
    app.tab = Tab::ALL[(tab - 1).min(4)];
    // Two refreshes so the speed history has points.
    for _ in 0..2 {
        app.refresh().await;
    }
    let buf = snapshot::render(&mut app, w, h);
    println!("{}", snapshot::to_text(&buf));
    std::fs::write(&out, snapshot::to_svg(&buf, "torrente")).expect("write svg");
}
