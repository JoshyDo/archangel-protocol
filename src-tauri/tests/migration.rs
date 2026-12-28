use anyhow::Result;
use archangel_protocol::store::Store;
use rusqlite::{Connection, OpenFlags};
use std::path::Path;

fn totals(path: &Path) -> Result<[i64; 5]> {
    let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut counts = [0; 5];
    for (n, t) in ["flow", "pr", "run", "merged", "event"].iter().enumerate() {
        counts[n] = c.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))?;
    }
    Ok(counts)
}

/// Run explicitly with ARCHANGEL_V2_DB set to an offline SQLite snapshot. No network or processes.
#[test]
#[ignore = "requires a version 2 snapshot"]
fn migrate_snapshot() -> Result<()> {
    let src = std::env::var("ARCHANGEL_V2_DB")?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("taktgeber.db");
    let before = totals(Path::new(&src))?;
    Connection::open_with_flags(src, OpenFlags::SQLITE_OPEN_READ_ONLY)?.backup(
        rusqlite::MAIN_DB,
        &path,
        None,
    )?;
    for _ in 0..2 {
        let db = Store::open(&path)?;
        assert!(db.running()?.is_empty());
        db.settings()?;
        let mut seen = 0;
        for w in db.flows()? {
            let f = w.flow;
            assert!(!f.on && !db.pending(&f.id)?);
            assert!(f == f.edit(serde_json::to_value(&f)?)?);
            let rows = db.overview(&f)?;
            seen += rows.len();
            for entry in rows {
                db.history(&f.id, entry.item.number)?;
            }
            db.stats(&f.id)?;
            db.efficiency(&f.id)?;
            db.recent(&f.id)?;
            db.done(&f.id)?;
        }
        assert_eq!(seen as i64, before[1]);
        drop(db);
        assert_eq!(totals(&dir.path().join("taktgeber-pre-v3.db"))?, before);
        assert_eq!(totals(&path)?[..4], before[..4]);
    }
    println!(
        "Verified migration and reopen: {} workflows, {} items, {} runs, {} completions.",
        before[0], before[1], before[2], before[3]
    );
    Ok(())
}
