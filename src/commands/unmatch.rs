//! Undo a match, even one you accepted and applied: the release goes back
//! to unidentified so the next `binyl match` looks it up from scratch.
//!
//! What `apply` put in the catalog stays until the files are read again
//! (`binyl scan --force`); the MusicBrainz ids go now, so `write` will not
//! write a wrong edition's ids into the files meanwhile.

use anyhow::{Result, bail};
use rusqlite::Connection;

pub fn run(conn: &mut Connection, query: &str) -> Result<()> {
    if query.trim().is_empty() {
        bail!("say which releases, e.g. `binyl unmatch \"metallica garage\"`");
    }
    let tx = conn.transaction()?;
    // Every word must appear, in any order: "metallica garage" finds
    // "Metallica - The $5.98 E.P.: Garage Days Re-Revisited".
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let ids: Vec<(i64, String)> = {
        let mut stmt = tx.prepare(
            "SELECT r.id, COALESCE(a.name, '?') || ' - ' || r.title FROM releases r
               LEFT JOIN artists a ON a.id = r.artist_id ORDER BY 2",
        )?;
        stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
            .filter_map(|r| r.ok())
            .filter(|(_, name)| {
                let name = name.to_lowercase();
                words.iter().all(|w| name.contains(w.as_str()))
            })
            .collect()
    };
    for (id, name) in &ids {
        tx.execute("DELETE FROM matches WHERE release_id = ?1", [id])?;
        tx.execute(
            "UPDATE releases SET mbid = NULL, group_mbid = NULL, edition_date = NULL,
                    release_type = NULL, label = NULL WHERE id = ?1",
            [id],
        )?;
        tx.execute("UPDATE tracks SET mbid = NULL WHERE release_id = ?1", [id])?;
        println!("{name}");
    }
    tx.commit()?;
    println!(
        "\n{} release(s) back to unidentified. Next: `binyl scan --force <folder>` if you changed the files, then `binyl match`.",
        ids.len()
    );
    Ok(())
}
