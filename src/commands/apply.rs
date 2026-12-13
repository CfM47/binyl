//! Take accepted MusicBrainz matches into the catalog: titles, artists,
//! guests, numbering, original year, type, label, sort names and ids.
//!
//! Only the catalog changes here. Writing tags into files is a later step.

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::collections::HashMap;

use crate::ascii::punctuation;
use crate::credits::{Named, split_musicbrainz};
use crate::matcher::Pair;
use crate::musicbrainz::{Client, Release};
use crate::ui;

struct Ready {
    release_id: i64,
    mbid: String,
    release: Option<Release>,
}

pub fn run(conn: &mut Connection, query: &str, dry_run: bool) -> Result<()> {
    apply(conn, query, dry_run, true)
}

/// Apply without asking, as part of a rebuild.
pub fn without_asking(conn: &mut Connection) -> Result<()> {
    apply(conn, "", false, false)
}

fn apply(conn: &mut Connection, query: &str, dry_run: bool, ask: bool) -> Result<()> {
    let ready = ready(conn, query)?;
    if ready.is_empty() {
        println!(
            "{}",
            ui::good("Nothing to apply: every accepted match is in the catalog.")
        );
        return Ok(());
    }
    let mut fetched = Vec::with_capacity(ready.len());
    {
        let mut client = Client::new(conn)?;
        let bar = ui::progress(ready.len(), "fetching releases (MusicBrainz, 1 a second)");
        for item in ready {
            bar.inc(1);
            let release = match item.release.clone() {
                Some(r) => r,
                None => client.release(&item.mbid)?,
            };
            fetched.push((item, release));
        }
        bar.finish_and_clear();
    }

    let tx = conn.transaction()?;
    let (mut releases, mut tracks) = (0, 0);
    let mut lines = Vec::new();
    for (item, release) in &fetched {
        let (before, changed) = apply_one(&tx, item, release)?;
        releases += 1;
        tracks += changed;
        let year = original_year(release)
            .map(|y| format!(" ({y})"))
            .unwrap_or_default();
        lines.push(format!(
            "{}  →  {} - {}{year}  {}",
            ui::dim(before),
            punctuation(&release.artist()),
            punctuation(&release.title),
            ui::dim(format!(
                "[{}], {changed} track(s)",
                release_type(release).unwrap_or_else(|| "?".into())
            ))
        ));
    }
    ui::list(&lines);
    println!(
        "\n{releases} release(s), {tracks} track(s) to update in the catalog (files are not touched)."
    );
    if dry_run {
        println!("Nothing saved (--dry-run).");
        tx.rollback()?;
        return Ok(());
    }
    if ask && !ui::confirm("Save these changes to the catalog?")? {
        tx.rollback()?;
        return Ok(());
    }
    tx.commit()?;
    println!(
        "{}",
        ui::good(format!("{releases} release(s), {tracks} track(s) updated."))
    );
    if ask {
        ui::next("binyl write", "puts the new metadata into the files' tags");
    }
    Ok(())
}

fn ready(conn: &Connection, query: &str) -> Result<Vec<Ready>> {
    let mut stmt = conn.prepare(
        "SELECT m.release_id, m.mbid, m.release_json
           FROM matches m JOIN releases r ON r.id = m.release_id
           LEFT JOIN artists a ON a.id = r.artist_id
          WHERE m.status IN ('auto','accepted') AND m.applied_at IS NULL AND m.mbid IS NOT NULL
            AND EXISTS (SELECT 1 FROM tracks t WHERE t.release_id = r.id AND t.status = 'owned')
            AND (COALESCE(a.name, '') || ' ' || r.title) LIKE '%' || ?1 || '%'
          ORDER BY a.name COLLATE NOCASE, r.year",
    )?;
    let rows = stmt
        .query_map([query], |r| {
            let release: Option<String> = r.get(2)?;
            Ok(Ready {
                release_id: r.get(0)?,
                mbid: r.get(1)?,
                release: release.and_then(|j| serde_json::from_str(&j).ok()),
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn original_year(release: &Release) -> Option<i64> {
    let date = release
        .release_group
        .as_ref()
        .and_then(|g| g.first_release_date.as_deref())
        .or(release.date.as_deref())?;
    date.get(..4)?.parse().ok()
}

/// "Album", "Album, Live", "EP".
fn release_type(release: &Release) -> Option<String> {
    let group = release.release_group.as_ref()?;
    let mut parts: Vec<String> = group.primary_type.iter().cloned().collect();
    parts.extend(group.secondary_types.iter().cloned());
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// Find or create an artist, filling in sort name and id the first time
/// MusicBrainz tells us them.
fn artist(tx: &Transaction, named: &Named) -> Result<i64> {
    let id = crate::db::artist_id(tx, &named.name)?;
    tx.execute(
        "UPDATE artists SET sort_name = COALESCE(sort_name, NULLIF(?2, '')),
                            mbid = COALESCE(mbid, NULLIF(?3, '')) WHERE id = ?1",
        params![id, named.sort_name, named.mbid],
    )?;
    Ok(id)
}

fn credit_text(credit: &[crate::musicbrainz::ArtistCredit]) -> String {
    punctuation(&crate::musicbrainz::credit_string(credit))
}

/// Returns how the release read before, and how many tracks were updated.
fn apply_one(tx: &Transaction, item: &Ready, release: &Release) -> Result<(String, usize)> {
    let before: String = tx.query_row(
        "SELECT COALESCE(a.name, '?') || ' - ' || r.title FROM releases r
           LEFT JOIN artists a ON a.id = r.artist_id WHERE r.id = ?1",
        [item.release_id],
        |r| r.get(0),
    )?;
    // Pair again from the files as they are now: the stored pairs date from
    // the match, and files may have been fixed, moved or removed since.
    let local = crate::commands::match_cmd::local_tracks(tx, item.release_id)?;
    let pairs: Vec<Pair> = crate::matcher::score(&before, &local, release).pairs;
    let (main, _) = split_musicbrainz(&release.artist_credit);
    let artist_id = main.first().map(|m| artist(tx, m)).transpose()?;

    // Two local folders that turned out to be the same edition ("Garage Inc"
    // and "Garage Inc.") become one release.
    let existing: Option<i64> = tx
        .query_row(
            "SELECT id FROM releases WHERE mbid = ?1 AND id != ?2",
            params![release.id, item.release_id],
            |r| r.get(0),
        )
        .optional()?;
    let target = match existing {
        Some(other) => {
            tx.execute(
                "UPDATE tracks SET release_id = ?1 WHERE release_id = ?2",
                params![other, item.release_id],
            )?;
            other
        }
        None => item.release_id,
    };

    let label = release
        .label_info
        .iter()
        .find_map(|l| l.label.as_ref().map(|l| punctuation(&l.name)));
    tx.execute(
        "UPDATE releases SET title = ?2, artist_id = ?3, artist_credit = ?4, year = ?5,
                release_type = ?6, label = ?7, track_total = NULL, disc_total = ?8,
                mbid = ?9, group_mbid = ?10, edition_date = ?11
          WHERE id = ?1",
        params![
            target,
            punctuation(&release.title),
            artist_id,
            credit_text(&release.artist_credit),
            original_year(release),
            release_type(release),
            label,
            release.media.len() as i64,
            release.id,
            release.release_group.as_ref().map(|g| g.id.clone()),
            release.date
        ],
    )?;

    let remote: HashMap<(i64, i64), (&crate::musicbrainz::Track, i64)> = release
        .media
        .iter()
        .flat_map(|m| {
            let count = m.track_count.max(m.tracks.len() as i64);
            m.tracks
                .iter()
                .map(move |t| ((m.position, t.position), (t, count)))
        })
        .collect();
    let mut changed = 0;
    for pair in &pairs {
        let Some((track, medium_total)) = remote.get(&(pair.disc, pair.position)) else {
            continue;
        };
        // A track without its own credit is by the release's artist.
        let credit = if track.artist_credit.is_empty() {
            &release.artist_credit
        } else {
            &track.artist_credit
        };
        tx.execute(
            "UPDATE tracks SET title = ?2, artist_credit = ?3, disc_no = ?4, track_no = ?5,
                    track_total = ?6, year = ?7, mbid = ?8
              WHERE id = ?1",
            params![
                pair.track_id,
                punctuation(&track.title),
                credit_text(credit),
                pair.disc,
                pair.position,
                medium_total,
                original_year(release),
                track.recording.id
            ],
        )?;
        tx.execute(
            "DELETE FROM track_artists WHERE track_id = ?1",
            [&pair.track_id],
        )?;
        let (main, featured) = split_musicbrainz(credit);
        let roles = main
            .iter()
            .map(|n| (n, "main"))
            .chain(featured.iter().map(|n| (n, "featured")));
        for (position, (named, role)) in roles.enumerate() {
            let id = artist(tx, named)?;
            tx.execute(
                "INSERT OR IGNORE INTO track_artists(track_id, artist_id, role, position)
                 VALUES (?1, ?2, ?3, ?4)",
                params![pair.track_id, id, role, position as i64],
            )?;
        }
        changed += 1;
    }

    tx.execute(
        "UPDATE matches SET applied_at = ?2 WHERE release_id = ?1",
        params![item.release_id, chrono::Utc::now().to_rfc3339()],
    )?;
    if target != item.release_id {
        tx.execute("DELETE FROM releases WHERE id = ?1", [item.release_id])?;
    }
    Ok((before, changed))
}
