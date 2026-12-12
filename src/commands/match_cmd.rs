//! Look every release up on MusicBrainz and remember the best candidate.
//! Nothing is written to tracks or files here: that is `review`/`apply`.

use anyhow::Result;
use rusqlite::{Connection, params};
use serde_json::json;

use crate::matcher::{self, AUTO_ACCEPT, LocalTrack, PROPOSE};
use crate::musicbrainz::{Client, Release};

/// Search hits fetched in full per local release. Each costs a second.
const CANDIDATES: usize = 3;

struct Pending {
    id: i64,
    artist: String,
    title: String,
}

pub fn run(conn: &Connection, query: &str, redo: bool, limit: Option<usize>) -> Result<()> {
    let mut client = Client::new(conn)?;
    let releases = releases_to_match(conn, query, redo)?;
    let total = limit.map_or(releases.len(), |l| l.min(releases.len()));
    let (mut auto, mut pending, mut none) = (0, 0, 0);

    for (i, release) in releases.iter().take(total).enumerate() {
        let local = local_tracks(conn, release.id)?;
        let (best, candidates) = match best_candidate(&mut client, release, &local) {
            Ok(found) => found,
            Err(e) => {
                println!("[{}/{total}] {} - {}: {e:#}", i + 1, release.artist, release.title);
                continue;
            }
        };
        let (status, mbid, score, pairs) = match &best {
            Some((r, s)) if s.score >= AUTO_ACCEPT => ("auto", Some(r.id.clone()), s.score, &s.pairs),
            Some((r, s)) if s.score >= PROPOSE => ("pending", Some(r.id.clone()), s.score, &s.pairs),
            Some((r, s)) => ("none", Some(r.id.clone()), s.score, &s.pairs),
            None => ("none", None, 0.0, &vec![]),
        };
        match status {
            "auto" => auto += 1,
            "pending" => pending += 1,
            _ => none += 1,
        }
        conn.execute(
            "INSERT OR REPLACE INTO matches(release_id, mbid, score, status, pairs_json, candidates, matched_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                release.id,
                mbid,
                score,
                status,
                serde_json::to_string(pairs)?,
                serde_json::to_string(&candidates)?,
                chrono::Utc::now().to_rfc3339()
            ],
        )?;
        let found = best
            .as_ref()
            .map(|(r, _)| {
                let year = r.release_group.as_ref().and_then(|g| g.first_release_date.clone()).unwrap_or_default();
                format!("{} - {} ({})", r.artist(), r.title, year.get(..4).unwrap_or("?"))
            })
            .unwrap_or_else(|| "no candidate".into());
        println!(
            "[{}/{total}] {:<7} {:.2}  {} - {}  →  {found}",
            i + 1,
            status,
            score,
            release.artist,
            release.title
        );
    }
    println!("\n{auto} auto, {pending} to review, {none} unmatched");
    Ok(())
}

fn releases_to_match(conn: &Connection, query: &str, redo: bool) -> Result<Vec<Pending>> {
    // Decisions a person made are never redone.
    let skip = if redo {
        "m.status IN ('accepted','rejected')"
    } else {
        "m.release_id IS NOT NULL"
    };
    let sql = format!(
        "SELECT r.id, COALESCE(a.name, ''), r.title FROM releases r
           LEFT JOIN artists a ON a.id = r.artist_id
           LEFT JOIN matches m ON m.release_id = r.id
          WHERE NOT ({skip})
            AND (COALESCE(a.name, '') || ' ' || r.title) LIKE '%' || ?1 || '%'
            AND EXISTS (SELECT 1 FROM tracks t WHERE t.release_id = r.id AND t.status = 'owned')
          ORDER BY a.name COLLATE NOCASE, r.year, r.title"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map([query], |r| Ok(Pending { id: r.get(0)?, artist: r.get(1)?, title: r.get(2)? }))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn local_tracks(conn: &Connection, release_id: i64) -> Result<Vec<LocalTrack>> {
    let mut stmt = conn.prepare(
        "SELECT id, disc_no, track_no, title, COALESCE(duration_ms, 0) FROM tracks
          WHERE release_id = ?1 AND status = 'owned'",
    )?;
    let rows = stmt
        .query_map([release_id], |r| {
            Ok(LocalTrack {
                id: r.get(0)?,
                disc: r.get(1)?,
                number: r.get(2)?,
                title: r.get(3)?,
                duration_ms: r.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

type Best = Option<(Release, matcher::Scored)>;

/// Search by artist and cleaned-up title, fetch the hits whose size is
/// closest to what is on disk, and keep the one that explains it best.
fn best_candidate(
    client: &mut Client,
    release: &Pending,
    local: &[LocalTrack],
) -> Result<(Best, Vec<serde_json::Value>)> {
    let title = matcher::strip_extras(&release.title);
    let title = if title.is_empty() { release.title.clone() } else { title };
    let mut hits = client.search_releases(&release.artist, &title, 25)?;
    if hits.is_empty() && !release.artist.is_empty() {
        hits = client.search_releases("", &title, 25)?;
    }
    // Closest track count first; MusicBrainz's own relevance breaks ties.
    let have = local.len() as i64;
    hits.sort_by_key(|h| {
        let count = h.track_count();
        let short = if count < have { 1000 } else { 0 };
        (short + (count - have).abs(), -h.score.unwrap_or(0))
    });
    hits.dedup_by(|a, b| a.title == b.title && a.track_count() == b.track_count() && a.date == b.date);

    let mut best: Best = None;
    let mut candidates = Vec::new();
    for hit in hits.iter().take(CANDIDATES) {
        let full = client.release(&hit.id)?;
        let scored = matcher::score(&release.title, local, &full);
        candidates.push(json!({ "mbid": full.id, "score": scored.score }));
        if best.as_ref().is_none_or(|(_, b)| scored.score > b.score) {
            best = Some((full, scored));
        }
    }
    Ok((best, candidates))
}
