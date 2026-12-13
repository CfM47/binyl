//! Catalog a folder of music in place. Reads files, never writes to them.

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::credits;
use crate::db::{self, ReleaseFields};
use crate::tags::{self, FileTags};

#[derive(Default)]
struct Report {
    added: usize,
    updated: usize,
    unchanged: usize,
    gone: usize,
    moved: usize,
    errors: Vec<(PathBuf, String)>,
}

pub fn run(conn: &mut Connection, root: &Path, force: bool) -> Result<()> {
    let root = root.canonicalize()?;
    let files: Vec<PathBuf> = walkdir::WalkDir::new(&root)
        .sort_by_file_name()
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file() && tags::is_audio(e.path()))
        .map(|e| e.into_path())
        .collect();

    let now = chrono::Utc::now().to_rfc3339();
    let mut report = Report::default();
    let mut seen = HashSet::new();
    let tx = conn.transaction()?;

    let bar = crate::ui::progress(files.len(), "scanning");
    for path in &files {
        bar.inc(1);
        let path_str = path.to_string_lossy().to_string();
        seen.insert(path_str.clone());
        let meta = std::fs::metadata(path)?;
        let size = meta.len() as i64;
        let mtime = meta
            .modified()?
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);

        let known: Option<(String, i64, i64, String)> = tx
            .query_row(
                "SELECT f.track_id, f.size, f.mtime, t.status FROM files f
                 JOIN tracks t ON t.id = f.track_id WHERE f.path = ?1",
                [&path_str],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        if let Some((_, s, m, status)) = &known
            && *s == size
            && *m == mtime
            && status == "owned"
            && !force
        {
            report.unchanged += 1;
            continue;
        }

        let tags = match tags::read(path) {
            Ok(t) => t,
            Err(e) => {
                report.errors.push((path.clone(), format!("{e:#}")));
                continue;
            }
        };
        let track_id = match &known {
            Some((id, ..)) => {
                report.updated += 1;
                id.clone()
            }
            None => {
                report.added += 1;
                uuid::Uuid::new_v4().to_string()
            }
        };
        store(&tx, &track_id, path, &path_str, size, mtime, &tags, &now)?;
    }
    bar.finish_and_clear();

    report.gone = mark_missing(&tx, &root, &seen, &now)?;
    report.moved = relink_moves(&tx)?;
    report.gone -= report.moved.min(report.gone);
    report.added -= report.moved.min(report.added);
    // Re-reading can move tracks to a corrected release or artist name,
    // leaving the old spelling behind with nothing in it.
    tx.execute("DELETE FROM releases WHERE NOT EXISTS (SELECT 1 FROM tracks t WHERE t.release_id = releases.id)", [])?;
    tx.execute(
        "DELETE FROM artists WHERE NOT EXISTS (SELECT 1 FROM releases r WHERE r.artist_id = artists.id)
            AND NOT EXISTS (SELECT 1 FROM track_artists ta WHERE ta.artist_id = artists.id)",
        [],
    )?;
    tx.commit()?;

    println!(
        "{} added, {} moved or renamed, {} updated, {} unchanged, {} gone, {} unreadable",
        report.added,
        report.moved,
        report.updated,
        report.unchanged,
        report.gone,
        report.errors.len()
    );
    if !report.errors.is_empty() {
        println!("{}", crate::ui::bad("Unreadable:"));
        let lines: Vec<String> = report
            .errors
            .iter()
            .map(|(path, err)| format!("{} ({err})", path.display()))
            .collect();
        crate::ui::list(&lines);
    }
    Ok(())
}

/// After a scan run by hand: what to do with what it found.
pub fn suggest(conn: &Connection) -> Result<()> {
    let unmatched: i64 = conn.query_row(
        "SELECT COUNT(*) FROM releases r
          WHERE NOT EXISTS (SELECT 1 FROM matches m WHERE m.release_id = r.id)
            AND EXISTS (SELECT 1 FROM tracks t WHERE t.release_id = r.id AND t.status = 'owned')",
        [],
        |r| r.get(0),
    )?;
    if unmatched > 0 {
        crate::ui::next(
            "binyl match",
            &format!("looks up the {unmatched} release(s) not yet on MusicBrainz"),
        );
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn store(
    tx: &Connection,
    track_id: &str,
    path: &Path,
    path_str: &str,
    size: i64,
    mtime: i64,
    tags: &FileTags,
    now: &str,
) -> Result<()> {
    let credit = tags
        .artist
        .as_deref()
        .map(|a| credits::parse(a, tags.title.as_deref()))
        .unwrap_or_default();

    let release_artist = tags
        .album_artist
        .clone()
        .or_else(|| credit.main.first().cloned());
    let release_artist_id = release_artist
        .as_deref()
        .map(|name| db::artist_id(tx, name))
        .transpose()?;
    let (album, marker_disc) = match tags.album.as_deref() {
        Some(a) => {
            let (title, disc) = tags::split_disc_marker(a);
            (Some(title), disc)
        }
        None => (None, None),
    };
    // A disc number in the tag beats one guessed from the album name, unless
    // the tag just says 1 on every folder.
    let disc_no = match (tags.disc_no, marker_disc) {
        (Some(d), Some(m)) if d <= 1 => Some(m),
        (Some(d), _) => Some(d),
        (None, m) => m,
    };
    let release_id = album
        .as_deref()
        .map(|album| {
            db::release_id(
                tx,
                release_artist_id,
                album,
                &ReleaseFields {
                    year: tags.year,
                    genre: tags.genre.clone(),
                    track_total: tags.track_total,
                    disc_total: tags.disc_total,
                    mbid: tags.release_mbid.clone(),
                    folder: path.parent().map(|p| p.to_string_lossy().to_string()),
                },
            )
        })
        .transpose()?;

    tx.execute(
        "INSERT INTO tracks(id, release_id, title, artist_credit, disc_no, track_no,
                            duration_ms, genre, year, mbid, status, added_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'owned', ?11)
         ON CONFLICT(id) DO UPDATE SET
            release_id = excluded.release_id, title = excluded.title,
            artist_credit = excluded.artist_credit, disc_no = excluded.disc_no,
            track_no = excluded.track_no, duration_ms = excluded.duration_ms,
            genre = excluded.genre, year = excluded.year, mbid = excluded.mbid,
            status = 'owned', gone_at = NULL, gone_reason = NULL",
        params![
            track_id,
            release_id,
            tags.title,
            tags.artist,
            disc_no,
            tags.track_no,
            tags.duration_ms,
            tags.genre,
            tags.year,
            tags.recording_mbid,
            now
        ],
    )?;

    tx.execute("DELETE FROM track_artists WHERE track_id = ?1", [track_id])?;
    let roles = credit
        .main
        .iter()
        .map(|n| (n, "main"))
        .chain(credit.featured.iter().map(|n| (n, "featured")));
    for (position, (name, role)) in roles.enumerate() {
        let artist_id = db::artist_id(tx, name)?;
        tx.execute(
            "INSERT OR IGNORE INTO track_artists(track_id, artist_id, role, position)
             VALUES (?1, ?2, ?3, ?4)",
            params![track_id, artist_id, role, position as i64],
        )?;
    }

    tx.execute(
        "INSERT INTO files(track_id, path, format, size, mtime, bitrate_kbps, sample_rate,
                           channels, has_embedded_cover, tags_json, scanned_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(path) DO UPDATE SET
            format = excluded.format, size = excluded.size, mtime = excluded.mtime,
            bitrate_kbps = excluded.bitrate_kbps, sample_rate = excluded.sample_rate,
            channels = excluded.channels, has_embedded_cover = excluded.has_embedded_cover,
            tags_json = excluded.tags_json, scanned_at = excluded.scanned_at,
            cover_width = NULL, cover_height = NULL, cover_bytes = NULL",
        params![
            track_id,
            path_str,
            tags.format,
            size,
            mtime,
            tags.bitrate_kbps,
            tags.sample_rate,
            tags.channels,
            tags.has_embedded_cover,
            serde_json::to_string(&tags.raw)?,
            now
        ],
    )?;
    Ok(())
}

/// Tracks whose file lived under `root` but was not found this time.
fn mark_missing(tx: &Connection, root: &Path, seen: &HashSet<String>, now: &str) -> Result<usize> {
    let mut stmt = tx.prepare(
        "SELECT f.track_id, f.path FROM files f
         JOIN tracks t ON t.id = f.track_id WHERE t.status = 'owned'",
    )?;
    let missing: Vec<String> = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .filter_map(|r| r.ok())
        .filter(|(_, p)| Path::new(p).starts_with(root) && !seen.contains(p))
        .map(|(id, _)| id)
        .collect();
    for id in &missing {
        tx.execute(
            "UPDATE tracks SET status = 'gone', gone_at = ?2,
                    gone_reason = 'file missing on rescan' WHERE id = ?1",
            params![id, now],
        )?;
    }
    Ok(missing.len())
}

/// Files can drift apart from their songs by a rename or a move: the old path
/// vanishes and a new one turns up. A song that went missing and a song that
/// arrived in the same scan or later, with the same length and the same
/// artist (or the very same file size), are one song: keep the older entry's
/// history on the new one and drop the false "gone".
fn relink_moves(tx: &Connection) -> Result<usize> {
    struct Song {
        id: String,
        artist: String,
        title: String,
        duration: i64,
        size: i64,
        added_at: String,
        gone_at: String,
    }
    let load = |status: &str| -> Result<Vec<Song>> {
        let mut stmt = tx.prepare(
            "SELECT t.id, COALESCE(a.name, t.artist_credit, ''), COALESCE(t.title, ''),
                    t.duration_ms, COALESCE(f.size, -1), t.added_at, COALESCE(t.gone_at, '')
             FROM tracks t
             LEFT JOIN files f ON f.track_id = t.id
             LEFT JOIN releases r ON r.id = t.release_id
             LEFT JOIN artists a ON a.id = r.artist_id
             WHERE t.status = ?1 AND t.duration_ms IS NOT NULL
               AND (t.status = 'owned' OR t.gone_reason = 'file missing on rescan')",
        )?;
        let rows = stmt
            .query_map([status], |r| {
                Ok(Song {
                    id: r.get(0)?,
                    artist: r.get(1)?,
                    title: r.get(2)?,
                    duration: r.get(3)?,
                    size: r.get(4)?,
                    added_at: r.get(5)?,
                    gone_at: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    };
    let gone = load("gone")?;
    if gone.is_empty() {
        return Ok(0);
    }
    let owned = load("owned")?;

    let mut candidates = Vec::new();
    for (gi, g) in gone.iter().enumerate() {
        for (oi, o) in owned.iter().enumerate() {
            let drift = (g.duration - o.duration).abs();
            if !around_the_same_time(&o.added_at, &g.added_at, &g.gone_at)
                || drift > MOVE_LENGTH_SLACK_MS
            {
                continue;
            }
            let same_file = g.size > 0 && g.size == o.size;
            let artist = crate::matcher::text_similarity(&g.artist, &o.artist);
            if !same_file && artist < MOVE_SAME_TEXT {
                continue;
            }
            let title = crate::matcher::text_similarity(&g.title, &o.title);
            let score = f64::from(u8::from(same_file)) + artist + title - drift as f64 / 10_000.0;
            candidates.push((score, gi, oi));
        }
    }
    candidates.sort_by(|a, b| b.0.total_cmp(&a.0));

    let (mut used_gone, mut used_owned) = (HashSet::new(), HashSet::new());
    let mut moved = 0;
    for (_, gi, oi) in candidates {
        if used_gone.contains(&gi) || used_owned.contains(&oi) {
            continue;
        }
        used_gone.insert(gi);
        used_owned.insert(oi);
        let (g, o) = (&gone[gi], &owned[oi]);
        tx.execute(
            "UPDATE tracks SET added_at = ?2 WHERE id = ?1",
            params![o.id, g.added_at],
        )?;
        tx.execute("DELETE FROM tracks WHERE id = ?1", [&g.id])?;
        moved += 1;
    }
    Ok(moved)
}

/// A move shows up as a new song arriving close to when the old one went,
/// before or after: scanning the new folder first and the old one later is
/// as common as the other way round. It must also be newer than the old one.
fn around_the_same_time(arrived: &str, old_added: &str, gone: &str) -> bool {
    use chrono::DateTime;
    let (Ok(arrived), Ok(old_added), Ok(gone)) = (
        DateTime::parse_from_rfc3339(arrived),
        DateTime::parse_from_rfc3339(old_added),
        DateTime::parse_from_rfc3339(gone),
    ) else {
        return arrived >= gone;
    };
    arrived > old_added && (arrived - gone).num_hours().abs() <= MOVE_WINDOW_HOURS
}

/// How far apart, in hours, a disappearance and an arrival can be and still
/// be one move.
const MOVE_WINDOW_HOURS: i64 = 24;

/// A retag can change a file's length by a few frames, not more.
const MOVE_LENGTH_SLACK_MS: i64 = 1_000;
const MOVE_SAME_TEXT: f64 = 0.85;

#[cfg(test)]
mod tests {
    use super::*;

    fn song(conn: &Connection, id: &str, title: &str, ms: i64, status: &str, at: &str) {
        conn.execute(
            "INSERT INTO tracks(id, title, artist_credit, duration_ms, status, added_at, gone_at, gone_reason)
             VALUES (?1, ?2, 'Incubus', ?3, ?4, ?5, ?6, ?7)",
            params![
                id,
                title,
                ms,
                status,
                at,
                (status == "gone").then_some(at),
                (status == "gone").then_some("file missing on rescan")
            ],
        )
        .unwrap();
    }

    #[test]
    fn a_renamed_song_keeps_its_history() {
        let conn = db::open(Path::new(":memory:")).unwrap();
        song(
            &conn,
            "old",
            "Bonus Track",
            200_000,
            "gone",
            "2026-01-02T10:00:00+00:00",
        );
        conn.execute(
            "UPDATE tracks SET added_at = '2025-01-01T00:00:00+00:00' WHERE id = 'old'",
            [],
        )
        .unwrap();
        // Scanned the new folder first, the old one an hour later.
        song(
            &conn,
            "new",
            "Love Song",
            200_400,
            "owned",
            "2026-01-02T09:00:00+00:00",
        );
        song(
            &conn,
            "deleted",
            "Glass",
            120_000,
            "gone",
            "2026-01-02T10:00:00+00:00",
        );
        song(
            &conn,
            "kept",
            "Nebula",
            120_000,
            "owned",
            "2024-01-01T00:00:00+00:00",
        );

        assert_eq!(relink_moves(&conn).unwrap(), 1);
        let added: String = conn
            .query_row("SELECT added_at FROM tracks WHERE id = 'new'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(added, "2025-01-01T00:00:00+00:00");
        let gone: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM tracks WHERE status = 'gone'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(gone, 1, "a song deleted for good stays gone");
    }
}
