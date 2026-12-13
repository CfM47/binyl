//! The library folder moved (by `mv`, a file manager, another disk): point
//! the catalog at the new place, so every song keeps its history instead of
//! showing as gone and added again.

use anyhow::{Context, Result, bail};
use rusqlite::Connection;
use std::path::{Path, PathBuf};

pub fn run(conn: &mut Connection, from: &Path, to: &Path, dry_run: bool) -> Result<()> {
    let to = to
        .canonicalize()
        .with_context(|| format!("no folder {}: move the music there first", to.display()))?;
    // The old folder is usually gone, so it is taken as written.
    let from = std::path::absolute(from)?;
    let from = PathBuf::from(from.to_string_lossy().trim_end_matches('/'));
    if from == to {
        bail!(
            "{} and {} are the same folder",
            from.display(),
            to.display()
        );
    }

    let prefix = format!("{}/", from.display());
    let mut stmt = conn.prepare(
        "SELECT f.path FROM files f JOIN tracks t ON t.id = f.track_id
          WHERE t.status = 'owned' AND substr(f.path, 1, length(?1)) = ?1",
    )?;
    let paths: Vec<String> = stmt
        .query_map([&prefix], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    if paths.is_empty() {
        bail!("the catalog has no songs under {}", from.display());
    }
    let missing: Vec<PathBuf> = paths
        .iter()
        .map(|p| to.join(&p[prefix.len()..]))
        .filter(|p| !p.exists())
        .collect();
    println!(
        "{} song(s) under {}: {} found under {}, {} not.",
        paths.len(),
        from.display(),
        paths.len() - missing.len(),
        to.display(),
        missing.len()
    );
    for p in missing.iter().take(10) {
        println!("  not there: {}", p.display());
    }
    // Most songs missing: likely the wrong folder, not a move.
    if missing.len() * 2 > paths.len() {
        bail!(
            "most songs are not under {}: is that the folder the music went to?",
            to.display()
        );
    }
    if dry_run {
        println!("Nothing changed (--dry-run).");
        return Ok(());
    }
    if !crate::ui::confirm(&format!("Point the catalog at {}?", to.display()))? {
        return Ok(());
    }
    let tx = conn.transaction()?;
    let moved = crate::commands::sync::move_prefix(&tx, &from, &to)?;
    tx.commit()?;
    // The configured library follows the music.
    let mut config = crate::config::load()?;
    if config.library.as_deref() == Some(from.as_path()) {
        config.library = Some(to.clone());
        crate::config::save(&config)?;
        println!("The configured library is now {}.", to.display());
    }
    println!(
        "{}",
        crate::ui::good(format!("{moved} file path(s) now under {}.", to.display()))
    );
    crate::ui::next(
        &format!("binyl scan {}", to.display()),
        "checks it: songs not found show as gone",
    );
    Ok(())
}
