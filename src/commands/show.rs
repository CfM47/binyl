//! Everything about one release: its tracks, who plays on them, the files.

use anyhow::Result;
use rusqlite::Connection;

use crate::ui::{self, duration, fit};

struct ReleaseRow {
    id: i64,
    artist: String,
    title: String,
    year: Option<i64>,
}

impl std::fmt::Display for ReleaseRow {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self.year {
            Some(y) => write!(f, "{} - {} ({y})", self.artist, self.title),
            None => write!(f, "{} - {}", self.artist, self.title),
        }
    }
}

pub fn run(conn: &Connection, query: &str) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT r.id, COALESCE(a.name, '?'), r.title, r.year, r.genre, r.folder
           FROM releases r LEFT JOIN artists a ON a.id = r.artist_id
          WHERE r.title LIKE '%' || ?1 || '%' OR a.name LIKE '%' || ?1 || '%'
             OR (COALESCE(a.name, '') || ' ' || r.title) LIKE '%' || ?1 || '%'
          ORDER BY a.name COLLATE NOCASE, r.year, r.title",
    )?;
    let rows: Vec<ReleaseRow> = stmt
        .query_map([query], |r| {
            Ok(ReleaseRow {
                id: r.get(0)?,
                artist: r.get(1)?,
                title: r.get(2)?,
                year: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let release = ui::pick("Release:", rows)?;

    let (genre, folder, total): (Option<String>, Option<String>, Option<i64>) = conn.query_row(
        // Track totals are per disc, so they only add up on single-disc releases.
        "SELECT genre, folder,
                CASE WHEN COALESCE(disc_total, 1) <= 1 THEN track_total END
           FROM releases WHERE id = ?1",
        [release.id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    println!("{release}");
    if let Some(g) = genre {
        println!("genre   {g}");
    }
    if let Some(f) = folder {
        println!("folder  {f}");
    }
    println!();

    let mut stmt = conn.prepare(
        "SELECT t.id, t.disc_no, t.track_no, t.title, t.duration_ms, t.status,
                f.format, f.bitrate_kbps,
                (SELECT GROUP_CONCAT(a.name, ', ') FROM track_artists ta
                   JOIN artists a ON a.id = ta.artist_id
                  WHERE ta.track_id = t.id AND ta.role = 'featured')
           FROM tracks t LEFT JOIN files f ON f.track_id = t.id
          WHERE t.release_id = ?1
          ORDER BY t.disc_no, t.track_no, t.title",
    )?;
    let tracks = stmt.query_map([release.id], |r| {
        Ok((
            r.get::<_, Option<i64>>(1)?,
            r.get::<_, Option<i64>>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<i64>>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, Option<i64>>(7)?,
            r.get::<_, Option<String>>(8)?,
        ))
    })?;
    let mut count = 0;
    let discs: i64 = conn.query_row(
        "SELECT COUNT(DISTINCT COALESCE(disc_no, 1)) FROM tracks WHERE release_id = ?1",
        [release.id],
        |r| r.get(0),
    )?;
    for t in tracks {
        let (disc, no, title, ms, status, format, kbps, featured) = t?;
        count += 1;
        let number = match (disc, no) {
            (Some(d), Some(n)) if discs > 1 => format!("{d}-{n:02}"),
            (_, Some(n)) => format!("{n:02}"),
            _ => "--".into(),
        };
        let mut name = title.unwrap_or_else(|| "(untitled)".into());
        if let Some(feat) = featured {
            name = format!("{name} [feat. {feat}]");
        }
        let quality = match (format, kbps) {
            (Some(f), Some(k)) => format!("{f} {k}k"),
            (Some(f), None) => f,
            _ => String::new(),
        };
        let gone = if status == "gone" { "  (gone)" } else { "" };
        println!(
            "{:>5}  {}  {:>6}  {}{gone}",
            number,
            fit(&name, 52),
            ms.map(duration).unwrap_or_default(),
            quality
        );
    }
    match total {
        Some(t) if t != count => println!("\n{count} of {t} tracks"),
        _ => println!("\n{count} track(s)"),
    }
    Ok(())
}
