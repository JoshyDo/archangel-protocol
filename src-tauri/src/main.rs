#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use archangel_protocol::{credentials::Credentials, device, files};
use std::io::Read;
mod desktop;

fn import() -> anyhow::Result<()> {
    let dir = device::directory()?;
    let _lock = device::lock(&dir)?;
    let mut bytes = Vec::new();
    std::io::stdin()
        .lock()
        .take(2_000_001)
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() <= 2_000_000, "Profile exceeds the import limit");
    Credentials::import(&dir, &bytes)
}

fn main() {
    let result = match std::env::args().nth(1).as_deref() {
        Some("--agent-files") => files::serve(std::env::args().nth(2).as_deref() == Some("write")),
        Some("--import-v2") => import(),
        _ => desktop::run(),
    };
    if let Err(e) = result {
        eprintln!("Archangel Protocol: {e}");
        std::process::exit(1);
    }
}
