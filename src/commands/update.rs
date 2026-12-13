//! Every step after adding or changing music, in order, asking before each
//! one that changes something: scan, match, review, apply, write, organize,
//! export, sync.

use anyhow::Result;
use rusqlite::Connection;
use std::path::Path;

use crate::{commands, config, ui};

pub fn run(conn: &mut Connection, db_path: &Path) -> Result<()> {
    let library = config::library(None)?;
    let ledger = config::load()?.ledger;
    ui::set_in_update(true);
    let result = steps(conn, db_path, &library, ledger.as_deref());
    ui::set_in_update(false);
    result
}

fn steps(
    conn: &mut Connection,
    db_path: &Path,
    library: &Path,
    ledger: Option<&Path>,
) -> Result<()> {
    let total = if ledger.is_some() { 8 } else { 7 };
    let mut n = 0;
    let mut step = |name: &str| {
        n += 1;
        println!(
            "\n{} {}",
            ui::heading(format!("[{n}/{total}] {name}")),
            ui::dim("─".repeat(40))
        );
    };

    step("scan: read new and changed files");
    commands::scan::run(conn, library, false)?;

    step("match: look new releases up on MusicBrainz");
    commands::match_cmd::run(conn, db_path, "", false, None, 4)?;

    step("review: the matches that need you");
    let pending: i64 = conn.query_row(
        "SELECT COUNT(*) FROM matches m WHERE m.status = 'pending'
            AND EXISTS (SELECT 1 FROM tracks t WHERE t.release_id = m.release_id
                          AND t.status = 'owned')",
        [],
        |r| r.get(0),
    )?;
    if pending == 0 {
        println!("{}", ui::good("Nothing waits for review."));
    } else if ui::confirm(&format!(
        "{pending} match(es) wait for you. Review them now?"
    ))? {
        commands::review::run(conn, "", false)?;
    }

    step("apply: take matches into the catalog");
    commands::apply::run(conn, "", false)?;

    step("write: put the catalog's metadata into the files");
    commands::write::run(conn, "", false)?;

    step("organize: move files into their folders");
    commands::organize::run(conn, library, "", false)?;

    if let Some(ledger) = ledger {
        step("export: keep the history in the ledger");
        let commit = ledger.join(".git").exists();
        commands::export::run(conn, ledger, commit)?;
    }

    step("sync: bring the copies on other disks up to date");
    commands::sync::run_all(conn, library, false)?;

    println!("\n{}", ui::good("All done."));
    Ok(())
}
