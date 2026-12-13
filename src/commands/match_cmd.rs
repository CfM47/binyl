//! Look every release up on MusicBrainz and remember the best candidate.
//! Nothing is written to tracks or files here: that is `review`/`apply`.

use anyhow::Result;
use rusqlite::{Connection, params};
use serde_json::json;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};

use crate::db;

use crate::matcher::{self, LocalTrack, PROPOSE};
use crate::musicbrainz::{Client, Release};

struct Pending {
    id: i64,
    artist: String,
    title: String,
}

pub fn run(
    conn: &Connection,
    db_path: &Path,
    query: &str,
    redo: bool,
    limit: Option<usize>,
    jobs: usize,
) -> Result<()> {
    let mut releases = releases_to_match(conn, query, redo)?;
    releases.truncate(limit.unwrap_or(usize::MAX));
    let total = releases.len();
    let queue = Arc::new(Mutex::new(VecDeque::from(releases)));
    let (send, results) = mpsc::channel();

    // Workers only talk to MusicBrainz; the requests themselves are paced
    // globally, so more workers just means less time waiting on slow replies.
    let workers: Vec<_> = (0..jobs.max(1))
        .map(|_| {
            let queue = Arc::clone(&queue);
            let send = send.clone();
            let db_path = db_path.to_path_buf();
            std::thread::spawn(move || -> Result<()> {
                let conn = db::open(&db_path)?;
                let mut client = Client::new(&conn)?;
                loop {
                    let Some(release) = queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front()
                    else {
                        return Ok(());
                    };
                    let found = local_tracks(&conn, release.id)
                        .and_then(|local| best_candidate(&mut client, &release, &local));
                    if send.send((release, found)).is_err() {
                        return Ok(());
                    }
                }
            })
        })
        .collect();
    drop(send);

    if total == 0 {
        println!("{}", crate::ui::good("Every release has been looked up."));
        return Ok(());
    }
    let bar = crate::ui::progress(total, "looking up on MusicBrainz (1 request a second)");
    let (mut auto, mut pending, mut none, mut failed) = (0, 0, 0, 0);
    for (release, found) in results {
        bar.inc(1);
        let (best, candidates) = match found {
            Ok(found) => found,
            Err(e) => {
                failed += 1;
                bar_print(
                    &bar,
                    crate::ui::bad(format!(
                        "failed   {} - {}: {e:#}",
                        release.artist, release.title
                    )),
                );
                continue;
            }
        };
        let (status, mbid, score, pairs) = match &best {
            Some((r, s)) if s.score >= crate::config::get().matching.auto_accept => {
                ("auto", Some(r.id.clone()), s.score, &s.pairs)
            }
            Some((r, s)) if s.score >= PROPOSE => {
                ("pending", Some(r.id.clone()), s.score, &s.pairs)
            }
            Some((r, s)) => ("none", Some(r.id.clone()), s.score, &s.pairs),
            None => ("none", None, 0.0, &vec![]),
        };
        match status {
            "auto" => auto += 1,
            "pending" => pending += 1,
            _ => none += 1,
        }
        conn.execute(
            "INSERT OR REPLACE INTO matches(release_id, mbid, score, status, pairs_json, candidates,
                                            matched_at, release_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                release.id,
                mbid,
                score,
                status,
                serde_json::to_string(pairs)?,
                serde_json::to_string(&candidates)?,
                chrono::Utc::now().to_rfc3339(),
                best.as_ref().map(|(r, _)| serde_json::to_string(r)).transpose()?
            ],
        )?;
        let found = best
            .as_ref()
            .map(|(r, _)| {
                let year = r
                    .release_group
                    .as_ref()
                    .and_then(|g| g.first_release_date.clone())
                    .unwrap_or_default();
                format!(
                    "{} - {} ({})",
                    r.artist(),
                    r.title,
                    year.get(..4).unwrap_or("?")
                )
            })
            .unwrap_or_else(|| "no candidate".into());
        // Auto matches need nothing from you: shown only with -v.
        let label = match status {
            "auto" => crate::ui::good(format!("{status:<8}")),
            "pending" => crate::ui::warn(format!("{status:<8}")),
            _ => crate::ui::dim(format!("{status:<8}")),
        };
        if status != "auto" || crate::ui::verbose() {
            bar_print(
                &bar,
                format!(
                    "{label} {score:.2}  {} - {}  {}",
                    release.artist,
                    release.title,
                    crate::ui::dim(format!("→  {found}"))
                ),
            );
        }
    }
    bar.finish_and_clear();
    for worker in workers {
        worker
            .join()
            .map_err(|_| anyhow::anyhow!("a matching worker panicked"))??;
    }
    println!(
        "\n{} taken, {} to review, {none} not found, {}",
        crate::ui::good(auto),
        if pending > 0 {
            crate::ui::warn(pending)
        } else {
            pending.to_string()
        },
        if failed > 0 {
            crate::ui::bad(format!("{failed} failed (run again to retry)"))
        } else {
            "0 failed".into()
        }
    );
    if pending > 0 {
        crate::ui::next("binyl review", "decides the matches that need you");
    } else if auto > 0 {
        crate::ui::next("binyl apply", "takes the matches into the catalog");
    }
    Ok(())
}

/// Take the MusicBrainz release a person names (its id or its page's
/// address, or its album's page) for the one release `query` picks out, as if accepted in review.
/// For albums the search cannot find: odd titles, wrong tags.
pub fn pin(conn: &Connection, query: &str, release: &str) -> Result<()> {
    let mbid = release
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(release)
        .to_string();
    if uuid::Uuid::parse_str(&mbid).is_err() {
        anyhow::bail!("{release} is not a MusicBrainz release id or address");
    }
    // Every release, decided or not: naming one is a decision too.
    let mut stmt = conn.prepare(
        "SELECT r.id, COALESCE(a.name, ''), r.title, r.folder FROM releases r
           LEFT JOIN artists a ON a.id = r.artist_id
          WHERE (COALESCE(a.name, '') || ' ' || r.title || ' ' || COALESCE(r.folder, ''))
                LIKE '%' || ?1 || '%'
            AND EXISTS (SELECT 1 FROM tracks t WHERE t.release_id = r.id AND t.status = 'owned')",
    )?;
    let found: Vec<(i64, String, String, Option<String>)> = stmt
        .query_map([query], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let (id, artist, title) = match found.as_slice() {
        [(id, artist, title, _)] => (*id, artist.clone(), title.clone()),
        [] => anyhow::bail!("no release matches \"{query}\""),
        many => {
            for (_, artist, title, folder) in many {
                println!(
                    "  {artist} - {title}  ({})",
                    folder.as_deref().unwrap_or("")
                );
            }
            anyhow::bail!(
                "\"{query}\" picks out {} releases: narrow it down",
                many.len()
            );
        }
    };
    let mut client = Client::new(conn)?;
    let local = local_tracks(conn, id)?;
    // An album's page (release group) works too: its best-fitting edition
    // is taken.
    let editions = if release.contains("release-group") {
        client.group_releases(&mbid)?
    } else {
        match client.release(&mbid) {
            Ok(r) => vec![r],
            Err(_) => client.group_releases(&mbid)?,
        }
    };
    let Some((remote, scored)) = editions
        .into_iter()
        .map(|r| {
            let s = matcher::score(&title, &local, &r);
            (r, s)
        })
        .max_by(|a, b| a.1.score.total_cmp(&b.1.score))
    else {
        anyhow::bail!("MusicBrainz has no release {mbid}");
    };
    conn.execute(
        "INSERT OR REPLACE INTO matches(release_id, mbid, score, status, pairs_json, candidates,
                                        matched_at, release_json)
         VALUES (?1, ?2, ?3, 'accepted', ?4, '[]', ?5, ?6)",
        params![
            id,
            remote.id,
            scored.score,
            serde_json::to_string(&scored.pairs)?,
            chrono::Utc::now().to_rfc3339(),
            serde_json::to_string(&remote)?
        ],
    )?;
    println!(
        "{artist} - {title}  →  {} - {}: accepted, {} of {} song(s) paired (score {:.2}).",
        remote.artist(),
        remote.title,
        scored.pairs.len(),
        local.len(),
        scored.score
    );
    println!("Run `binyl apply` to take it in.");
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
        .query_map([query], |r| {
            Ok(Pending {
                id: r.get(0)?,
                artist: r.get(1)?,
                title: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

pub(crate) fn local_tracks(conn: &Connection, release_id: i64) -> Result<Vec<LocalTrack>> {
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

/// Release groups tried per local release; each costs one request.
const GROUPS: usize = 2;

/// Find the release group (the album, across all its editions) by title and
/// artist, then score every edition of it at once. Two requests for most
/// releases, three when the first group is not convincing.
fn best_candidate(
    client: &mut Client,
    release: &Pending,
    local: &[LocalTrack],
) -> Result<(Best, Vec<serde_json::Value>)> {
    let artist = crate::ascii::search_fold(&release.artist);
    let core = matcher::strip_extras(&release.title);
    let core = if core.is_empty() {
        release.title.clone()
    } else {
        core
    };
    let (mut best, mut candidates) = try_groups(client, release, local, &artist, &core)?;
    let mut retry = |title: &str, artist: &str, best: &mut Best| -> Result<()> {
        if best.as_ref().is_some_and(|(_, s)| s.score >= PROPOSE) {
            return Ok(());
        }
        let (other, more) = try_groups(client, release, local, artist, title)?;
        candidates.extend(more);
        if let Some((r, s)) = other
            && best.as_ref().is_none_or(|(_, b)| s.score > b.score)
        {
            *best = Some((r, s));
        }
        Ok(())
    };
    // The bracketed part may be the real title: "VOL.3 (THE SUBLIMINAL
    // VERSES)" is "Vol. 3: (The Subliminal Verses)".
    if core != release.title {
        retry(&release.title, &artist, &mut best)?;
    }
    // Compilations are credited to "Various Artists" and stylised names
    // rarely match: when the artist got in the way, search by title alone.
    if !artist.is_empty() {
        retry(&core, "", &mut best)?;
    }
    Ok((best, candidates))
}

fn try_groups(
    client: &mut Client,
    release: &Pending,
    local: &[LocalTrack],
    artist: &str,
    title: &str,
) -> Result<(Best, Vec<serde_json::Value>)> {
    let mut groups = client.search_release_groups(artist, title, 10)?;
    let close = |groups: &[crate::musicbrainz::ReleaseGroup]| {
        groups
            .iter()
            .any(|g| matcher::text_similarity(title, &g.title) >= 0.8)
    };
    if !close(&groups) {
        groups.extend(client.fuzzy_release_groups(artist, title, 10)?);
    }
    // A handful of tracks may well be a single; a full folder is not. Plain
    // studio releases beat the live bootlegs and compilations that share
    // their name, and the artist has to fit too.
    let wants_single = local.len() <= 3;
    let rank = |g: &crate::musicbrainz::ReleaseGroup| {
        let single = g.primary_type.as_deref() == Some("Single");
        let type_fit = if single == wants_single { 0.1 } else { 0.0 };
        let plain = if g.secondary_types.is_empty() && g.primary_type.is_some() {
            0.1
        } else {
            0.0
        };
        let artist = if release.artist.is_empty() {
            0.0
        } else {
            0.2 * matcher::text_similarity(
                &release.artist,
                &crate::musicbrainz::credit_string(&g.artist_credit),
            )
        };
        matcher::text_similarity(title, &g.title)
            + type_fit
            + plain
            + artist
            + g.score.unwrap_or(0) as f64 / 1000.0
    };
    groups.sort_by(|a, b| {
        rank(b).total_cmp(&rank(a)).then_with(|| {
            let date = |g: &crate::musicbrainz::ReleaseGroup| {
                g.first_release_date
                    .clone()
                    .filter(|d| !d.is_empty())
                    .unwrap_or_else(|| "9999".into())
            };
            date(a).cmp(&date(b))
        })
    });

    let mut best: Best = None;
    let mut candidates = Vec::new();
    for group in groups.iter().take(GROUPS) {
        for edition in client.group_releases(&group.id)? {
            let scored = matcher::score(&release.title, local, &edition);
            if best
                .as_ref()
                .is_none_or(|(b, s)| better(&edition, &scored, b, s, local.len()))
            {
                best = Some((edition, scored));
            }
        }
        if let Some((r, s)) = &best {
            candidates.push(json!({ "group": group.id, "mbid": r.id, "score": s.score }));
            if s.score >= crate::config::get().matching.auto_accept {
                break;
            }
        }
    }
    Ok((best, candidates))
}

/// Higher score wins; among editions that explain the files equally well,
/// prefer an official one with the same number of tracks, then the oldest.
fn better(
    a: &Release,
    sa: &matcher::Scored,
    b: &Release,
    sb: &matcher::Scored,
    have: usize,
) -> bool {
    if (sa.score - sb.score).abs() > 1e-6 {
        return sa.score > sb.score;
    }
    let key = |r: &Release| {
        (
            r.status.as_deref() != Some("Official"),
            (r.track_count() - have as i64).abs(),
            r.date
                .clone()
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| "9999".into()),
        )
    };
    key(a) < key(b)
}

/// A line above the progress bar, on stdout, so it also reaches pipes.
fn bar_print(bar: &indicatif::ProgressBar, line: String) {
    bar.suspend(|| println!("{line}"));
}
