//! How big the library is, and how much of its metadata needs work.

use anyhow::Result;
use rusqlite::Connection;
use std::path::Path;

use crate::tags::looks_mojibake;

/// Below this bitrate a file counts as low quality.
pub const LOW_BITRATE_KBPS: i64 = 128;

fn count(conn: &Connection, sql: &str) -> Result<i64> {
    Ok(conn.query_row(sql, [], |r| r.get(0))?)
}

fn column(conn: &Connection, sql: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map([], |r| r.get::<_, Option<String>>(0))?
        .filter_map(|r| r.ok().flatten())
        .collect();
    Ok(rows)
}

fn line(label: &str, value: i64, of: i64) {
    if of > 0 {
        println!(
            "  {label:<28}{value:>7}  ({:.1}%)",
            value as f64 * 100.0 / of as f64
        );
    } else {
        println!("  {label:<28}{value:>7}");
    }
}

pub fn run(conn: &Connection) -> Result<()> {
    let owned = count(conn, "SELECT COUNT(*) FROM tracks WHERE status = 'owned'")?;
    let gone = count(conn, "SELECT COUNT(*) FROM tracks WHERE status = 'gone'")?;
    let releases = count(conn, "SELECT COUNT(*) FROM releases")?;
    let artists = count(
        conn,
        "SELECT COUNT(DISTINCT artist_id) FROM track_artists WHERE role = 'main'",
    )?;
    let bytes = count(
        conn,
        "SELECT COALESCE(SUM(f.size), 0) FROM files f
           JOIN tracks t ON t.id = f.track_id WHERE t.status = 'owned'",
    )?;
    let ms = count(
        conn,
        "SELECT COALESCE(SUM(duration_ms), 0) FROM tracks WHERE status = 'owned'",
    )?;

    println!("library");
    line("tracks owned", owned, 0);
    line("tracks gone", gone, 0);
    line("releases", releases, 0);
    line("artists", artists, 0);
    println!(
        "  {:<28}{:>7.1} GiB, {} h",
        "size, playtime",
        bytes as f64 / (1u64 << 30) as f64,
        ms / 3_600_000
    );

    println!("\nformats");
    let mut stmt = conn.prepare(
        "SELECT f.format, COUNT(*) FROM files f JOIN tracks t ON t.id = f.track_id
          WHERE t.status = 'owned' GROUP BY f.format ORDER BY 2 DESC",
    )?;
    for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
        let (format, n) = row?;
        line(&format, n, owned);
    }

    println!("\nbitrate");
    let owned_files = "FROM files f JOIN tracks t ON t.id = f.track_id WHERE t.status = 'owned'";
    for (label, cond) in [
        (
            format!("< {LOW_BITRATE_KBPS} kbps (low)"),
            format!("f.bitrate_kbps < {LOW_BITRATE_KBPS}"),
        ),
        (
            "128-191 kbps".into(),
            "f.bitrate_kbps BETWEEN 128 AND 191".into(),
        ),
        (
            "192-255 kbps".into(),
            "f.bitrate_kbps BETWEEN 192 AND 255".into(),
        ),
        (">= 256 kbps".into(), "f.bitrate_kbps >= 256".into()),
        ("unknown".into(), "f.bitrate_kbps IS NULL".into()),
    ] {
        line(
            &label,
            count(conn, &format!("SELECT COUNT(*) {owned_files} AND {cond}"))?,
            owned,
        );
    }

    println!("\nmissing on owned tracks");
    for (label, cond) in [
        ("title", "title IS NULL"),
        ("artist", "artist_credit IS NULL"),
        ("album", "release_id IS NULL"),
        ("year", "year IS NULL"),
        ("track number", "track_no IS NULL"),
        ("genre", "genre IS NULL"),
        ("MusicBrainz id", "mbid IS NULL"),
    ] {
        let n = count(
            conn,
            &format!("SELECT COUNT(*) FROM tracks WHERE status = 'owned' AND {cond}"),
        )?;
        line(label, n, owned);
    }
    let no_cover = column(
        conn,
        "SELECT r.folder FROM releases r
          WHERE NOT EXISTS (SELECT 1 FROM tracks t JOIN files f ON f.track_id = t.id
                             WHERE t.release_id = r.id AND f.has_embedded_cover = 1)",
    )?
    .iter()
    .filter(|folder| !folder_has_image(Path::new(folder)))
    .count() as i64;
    line("cover art (releases)", no_cover, releases);

    println!("\nproblems");
    let mut texts = column(conn, "SELECT title FROM tracks WHERE status = 'owned'")?;
    texts.extend(column(
        conn,
        "SELECT artist_credit FROM tracks WHERE status = 'owned'",
    )?);
    texts.extend(column(conn, "SELECT title FROM releases")?);
    line(
        "broken text encoding",
        texts.iter().filter(|t| looks_mojibake(t)).count() as i64,
        0,
    );
    line(
        "incomplete releases",
        count(
            conn,
            "SELECT COUNT(*) FROM (
               SELECT r.id FROM releases r JOIN tracks t ON t.release_id = r.id
                WHERE t.status = 'owned' AND COALESCE(r.disc_total, 1) <= 1
                GROUP BY r.id
               HAVING COUNT(DISTINCT COALESCE(t.disc_no, 1)) <= 1
                  AND COUNT(*) < MAX(r.track_total))",
        )?,
        releases,
    );
    line(
        "possible duplicate tracks",
        count(
            conn,
            "SELECT COALESCE(SUM(n - 1), 0) FROM (
               SELECT COUNT(*) AS n FROM tracks
                WHERE status = 'owned' AND title IS NOT NULL
                GROUP BY LOWER(artist_credit), LOWER(title) HAVING n > 1)",
        )?,
        owned,
    );

    let mirrors = crate::commands::sync::mirrors(conn)?;
    if !mirrors.is_empty() {
        println!("\ncopies");
        for (name, path, synced) in mirrors {
            // Songs taken in or let go since: what the copy is behind on.
            let behind: i64 = conn.query_row(
                "SELECT (SELECT COUNT(*) FROM tracks WHERE added_at > ?1)
                      + (SELECT COUNT(*) FROM tracks WHERE gone_at > ?1)
                      + (SELECT COUNT(*) FROM files WHERE scanned_at > ?1)",
                [&synced],
                |r| r.get(0),
            )?;
            let days = chrono::DateTime::parse_from_rfc3339(&synced)
                .map(|t| (chrono::Utc::now() - t.with_timezone(&chrono::Utc)).num_days())
                .unwrap_or(0);
            let state = if behind == 0 {
                "up to date".to_string()
            } else {
                format!("{behind} change(s) behind")
            };
            println!("  {name:<30} synced {days} day(s) ago, {state}  ({path})");
        }
    }
    Ok(())
}

/// A cover.jpg, folder.png or any other picture sitting next to the tracks.
fn folder_has_image(folder: &Path) -> bool {
    std::fs::read_dir(folder).is_ok_and(|entries| {
        entries.filter_map(|e| e.ok()).any(|e| {
            e.path()
                .extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| {
                    matches!(
                        x.to_ascii_lowercase().as_str(),
                        "jpg" | "jpeg" | "png" | "webp"
                    )
                })
        })
    })
}
