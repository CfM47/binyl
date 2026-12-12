//! Walk the matches that were not good enough to take unasked, one at a
//! time, and record a decision for each. Still writes nothing to files.

use anyhow::Result;
use inquire::Select;
use rusqlite::{Connection, params};
use std::collections::{HashMap, HashSet};

use crate::matcher::Pair;
use crate::musicbrainz::{Client, Release};
use crate::ui::{duration, fit};

struct Item {
    release_id: i64,
    artist: String,
    title: String,
    mbid: String,
    score: f64,
    pairs: Vec<Pair>,
    /// Stored by `match`; older rows fall back to a lookup.
    release: Option<Release>,
}

const CHOICES: [&str; 5] = [
    "Yes: use MusicBrainz names, numbers and year for these files",
    "No: a different album, leave these files alone",
    "Not sure: skip it for now",
    "Open it on musicbrainz.org",
    "Quit (decisions so far are saved)",
];

pub fn run(conn: &Connection, query: &str, include_auto: bool) -> Result<()> {
    let mut client = Client::new(conn)?;
    let mut seen = HashSet::new();
    let mut reviewed = 0;
    // `match` may still be running in the background: when the queue runs
    // dry, look again, so new arrivals are picked up without restarting.
    loop {
        let items: Vec<Item> = queue(conn, query, include_auto)?
            .into_iter()
            .filter(|i| !seen.contains(&i.release_id))
            .collect();
        if items.is_empty() {
            break;
        }
        for item in &items {
            seen.insert(item.release_id);
            reviewed += 1;
            let status = loop {
                crate::ui::clear_screen();
                println!(
                    "Review {reviewed} ({} more queued) · match {:.0}%\n",
                    items.len() - 1,
                    item.score * 100.0
                );
                show(conn, &mut client, item)?;
                let choice = Select::new("Is this the same album?", CHOICES.to_vec())
                    .without_filtering()
                    .prompt()?;
                match choice {
                    c if c == CHOICES[0] => break Some("accepted"),
                    c if c == CHOICES[1] => break Some("rejected"),
                    c if c == CHOICES[2] => break None,
                    c if c == CHOICES[3] => {
                        let url = format!("https://musicbrainz.org/release/{}", item.mbid);
                        let _ = std::process::Command::new("xdg-open").arg(&url).spawn();
                    }
                    _ => return Ok(()),
                }
            };
            let Some(status) = status else { continue };
            conn.execute(
                "UPDATE matches SET status = ?2 WHERE release_id = ?1",
                params![item.release_id, status],
            )?;
        }
    }
    if reviewed == 0 {
        println!("nothing to review.");
    } else {
        println!(
            "queue empty. If `binyl match` is still running, more will arrive: run review again."
        );
    }
    Ok(())
}

fn queue(conn: &Connection, query: &str, include_auto: bool) -> Result<Vec<Item>> {
    let statuses = if include_auto {
        "'pending','auto'"
    } else {
        "'pending'"
    };
    let sql = format!(
        "SELECT m.release_id, COALESCE(a.name, ''), r.title, m.mbid, m.score, m.pairs_json,
                m.release_json
           FROM matches m JOIN releases r ON r.id = m.release_id
           LEFT JOIN artists a ON a.id = r.artist_id
          WHERE m.status IN ({statuses}) AND m.mbid IS NOT NULL
            AND (COALESCE(a.name, '') || ' ' || r.title) LIKE '%' || ?1 || '%'
          ORDER BY m.score DESC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let items = stmt
        .query_map([query], |r| {
            let pairs: String = r.get(5)?;
            let release: Option<String> = r.get(6)?;
            Ok(Item {
                release_id: r.get(0)?,
                artist: r.get(1)?,
                title: r.get(2)?,
                mbid: r.get(3)?,
                score: r.get(4)?,
                pairs: serde_json::from_str(&pairs).unwrap_or_default(),
                release: release.and_then(|j| serde_json::from_str(&j).ok()),
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(items)
}

/// Local tracks on the left, the MusicBrainz track each was paired with on
/// the right; unpaired tracks on either side are shown too.
fn show(conn: &Connection, client: &mut Client, item: &Item) -> Result<()> {
    let release = match &item.release {
        Some(r) => r.clone(),
        None => client.release(&item.mbid)?,
    };
    let year = release
        .release_group
        .as_ref()
        .and_then(|g| g.first_release_date.as_deref())
        .and_then(|d| d.get(..4))
        .unwrap_or("?");
    println!("your files   {} - {}", item.artist, item.title);
    println!(
        "musicbrainz  {} - {} ({year}, {} {}, {} tracks)",
        release.artist(),
        release.title,
        release.country.as_deref().unwrap_or("?"),
        release.formats(),
        release.track_count()
    );
    println!(
        "             https://musicbrainz.org/release/{}\n",
        release.id
    );

    let mut stmt = conn.prepare(
        "SELECT id, track_no, title, COALESCE(duration_ms, 0) FROM tracks
          WHERE release_id = ?1 AND status = 'owned' ORDER BY disc_no, track_no, title",
    )?;
    let local: HashMap<String, (Option<i64>, Option<String>, i64)> = stmt
        .query_map([item.release_id], |r| {
            Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let by_remote: HashMap<(i64, i64), &Pair> = item
        .pairs
        .iter()
        .map(|p| ((p.disc, p.position), p))
        .collect();

    const WIDTH: usize = 39;
    let cell = |n: Option<i64>, title: &str, ms: i64| {
        format!(
            "{:>2} {} {:>5}",
            n.map(|n| n.to_string()).unwrap_or_default(),
            fit(title, 30),
            duration(ms)
        )
    };
    println!("  {}     MUSICBRAINZ", fit("YOUR FILES", WIDTH));
    // With a handful of tracks from a big release, the unpaired rows are noise.
    let compact = (local.len() as i64) * 2 < release.track_count();
    for medium in &release.media {
        for track in &medium.tracks {
            let paired = by_remote.get(&(medium.position, track.position));
            if compact && paired.is_none() {
                continue;
            }
            let right = cell(
                Some(track.position),
                &track.title,
                track.length.unwrap_or(0),
            );
            let mine = paired.and_then(|p| local.get(&p.track_id));
            let left = mine
                .map(|(n, t, ms)| cell(*n, t.as_deref().unwrap_or("?"), *ms))
                .unwrap_or_else(|| fit("   (you do not have this one)", WIDTH));
            // "=" lengths agree, "~" they differ by more than a few seconds.
            let mark = match (mine, track.length) {
                (Some((_, _, ms)), Some(len)) if (ms - len).abs() > 3000 => "~",
                (Some(_), _) => "=",
                (None, _) => " ",
            };
            println!("  {left}  {mark}  {right}");
        }
    }
    if compact {
        println!("  (showing only the {} paired tracks)", item.pairs.len());
    }
    let paired: std::collections::HashSet<&str> =
        item.pairs.iter().map(|p| p.track_id.as_str()).collect();
    for (id, (n, t, ms)) in &local {
        if !paired.contains(id.as_str()) {
            println!(
                "  {}     (not on this release)",
                cell(*n, t.as_deref().unwrap_or("?"), *ms)
            );
        }
    }
    println!("\n  = same length   ~ length differs by more than 3 s\n");
    Ok(())
}
