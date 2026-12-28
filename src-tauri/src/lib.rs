//! Archangel's workflow engine. The scheduler has no dependency on a window or webview.

use std::time::{SystemTime, UNIX_EPOCH};

pub mod agent;
pub mod assignment;
pub mod budget;
pub mod catalog;
pub mod credentials;
pub mod decide;
pub mod device;
pub mod engine;
pub mod files;
pub mod github;
pub mod installation;
pub mod model;
pub mod process;
pub mod service;
pub mod sharing;
pub mod store;
pub mod updates;
pub mod workspace;

#[derive(Debug)]
pub enum Fault {
    Agent(String),
    Stopped,
    Moved,
    Throttled(String),
}
impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Agent(s) | Self::Throttled(s) => s,
            Self::Stopped => "Stopped",
            Self::Moved => "New revision",
        })
    }
}
impl std::error::Error for Fault {}

pub fn private_dir(path: &std::path::Path) -> anyhow::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    Ok(())
}

pub fn shorten(text: &str, chars: usize) -> String {
    text.chars().take(chars).collect()
}
pub fn clock_text(ms: i64) -> String {
    use time::{OffsetDateTime, UtcOffset};
    let t = OffsetDateTime::from_unix_timestamp(ms / 1000).unwrap_or(OffsetDateTime::UNIX_EPOCH);
    let local = t.to_offset(UtcOffset::local_offset_at(t).unwrap_or(UtcOffset::UTC));
    format!(
        "{:02}:{:02}:{:02}",
        local.hour(),
        local.minute(),
        local.second()
    )
}

pub fn http(seconds: u64) -> anyhow::Result<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder()
        .user_agent("Archangel Protocol")
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(seconds))
        .build()?)
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
