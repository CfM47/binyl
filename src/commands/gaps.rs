//! Studio albums you lack by artists whose albums you mostly have: what to
//! look for, new releases included. Albums you had and let go are listed
//! too, marked: often they went for being badly ripped or low quality.

use anyhow::Result;
use rusqlite::Connection;
use std::collections::{BTreeMap, HashSet};

use crate::matcher;
use crate::musicbrainz::Client;

struct Artist {
    mbid: String,
    name: String,
    owned: HashSet<String>,
    gone: HashSet<String>,
    /// Albums you had, by title: most went before binyl identified them.
    gone_titles: Vec<String>,
}

impl Artist {
    fn had(&self, group: &crate::musicbrainz::ReleaseGroup) -> bool {
        !self.owned.contains(&group.id)
            && (self.gone.contains(&group.id)
                || self
                    .gone_titles
                    .iter()
                    .any(|t| matcher::text_similarity(t, &group.title) >= 0.85))
    }
}

pub fn run(conn: &Connection, share: f64, since: i32, low: i64) -> Result<()> {
    let artists = artists(conn)?;
    let bar = crate::ui::progress(artists.len(), "asking MusicBrainz for each artist's albums");
    let mut client = Client::new(conn)?;
    let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
    let (mut shown, mut lacking, mut new) = (0, 0, 0);
    for artist in &artists {
        bar.inc(1);
        let albums = match client.artist_albums(&artist.mbid) {
            Ok(a) => a,
            Err(e) => {
                bar.suspend(|| println!("{}", crate::ui::bad(format!("{}: {e:#}", artist.name))));
                continue;
            }
        };
        // Studio albums: no live, compilation, soundtrack or demo tag.
        let mut studio: Vec<_> = albums
            .into_iter()
            .filter(|g| g.primary_type.as_deref() == Some("Album") && g.secondary_types.is_empty())
            .filter(|g| artist.owned.contains(&g.id) || !is_reissue(&g.title))
            .collect();
        studio.sort_by(|a, b| a.first_release_date.cmp(&b.first_release_date));
        let have = studio
            .iter()
            .filter(|g| artist.owned.contains(&g.id))
            .count();
        let had = studio.iter().filter(|g| artist.had(g)).count();
        // An album you had counts as one you know: it went for being badly
        // ripped or filed, not for being unwanted.
        if have + had < 2 || ((have + had) as f64) < share * studio.len() as f64 {
            continue;
        }
        let missing: Vec<_> = studio
            .iter()
            .filter(|g| !artist.owned.contains(&g.id))
            .collect();
        if missing.is_empty() {
            continue;
        }
        shown += 1;
        let mut text = String::new();
        let had_note = if had > 0 {
            format!(", had {had} more")
        } else {
            String::new()
        };
        text.push_str(&format!(
            "\n{} {}\n",
            crate::ui::heading(&artist.name),
            crate::ui::dim(format!("(have {have} of {}{had_note})", studio.len()))
        ));
        for g in missing {
            let date = g.first_release_date.clone().unwrap_or_default();
            let year = date.get(..4).unwrap_or("????");
            let note = if artist.had(g) {
                crate::ui::dim(" (you had it)")
            } else if !date.is_empty() && date > today {
                crate::ui::dim(" (coming)")
            } else if year.parse::<i32>().is_ok_and(|y| y >= since) {
                new += 1;
                crate::ui::good(" (new)")
            } else {
                String::new()
            };
            lacking += 1;
            text.push_str(&format!("  {year}  {}{note}\n", g.title));
        }
        bar.suspend(|| print!("{text}"));
    }
    bar.finish_and_clear();
    println!(
        "\n{lacking} album(s) to look for from {shown} artist(s), {new} of them since {since}."
    );
    poor_quality(conn, low)
}

/// Albums you have, but mostly below `low` kbps: worth finding again.
fn poor_quality(conn: &Connection, low: i64) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT COALESCE(r.artist_credit, a.name, '?'), r.year, r.title,
                MIN(f.bitrate_kbps), CAST(AVG(f.bitrate_kbps) AS INTEGER),
                SUM(f.bitrate_kbps < ?1), COUNT(*)
           FROM tracks t JOIN files f ON f.track_id = t.id
           JOIN releases r ON r.id = t.release_id LEFT JOIN artists a ON a.id = r.artist_id
          WHERE t.status = 'owned' AND f.bitrate_kbps IS NOT NULL
          GROUP BY r.id
         HAVING COUNT(*) > 1 AND SUM(f.bitrate_kbps < ?1) * 2 > COUNT(*)
          ORDER BY AVG(f.bitrate_kbps), 1",
    )?;
    // Artist, year, title, lowest and average kbps, poor songs, songs.
    type Row = (String, Option<i64>, String, i64, i64, i64, i64);
    let rows: Vec<Row> = stmt
        .query_map([low], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    if rows.is_empty() {
        return Ok(());
    }
    println!("\nTo find again, below {low} kbps:");
    for (artist, year, title, min, avg, poor, all) in &rows {
        let year = year.map(|y| y.to_string()).unwrap_or_else(|| "????".into());
        let range = if min == avg {
            format!("{avg} kbps")
        } else {
            format!("{min}-{avg} kbps")
        };
        let share = if poor == all {
            String::new()
        } else {
            format!(", {poor} of {all} songs")
        };
        println!("  {artist} - {year} - {title}  ({range}{share})");
    }
    println!("{} album(s) in poor quality.", rows.len());
    Ok(())
}

/// An album filed apart that is an old one again: "Leveler: 10th
/// Anniversary Edition", "Animals as Leaders (Encore Edition)", a demo.
fn is_reissue(title: &str) -> bool {
    let t = title.to_lowercase();
    ["edition", "anniversary", "remaster", "reissue", "demo"]
        .iter()
        .any(|w| t.contains(w))
}

/// Artists of identified albums you own, with the albums (release groups)
/// you own and the ones you had and no longer do.
fn artists(conn: &Connection) -> Result<Vec<Artist>> {
    let mut stmt = conn.prepare(
        "SELECT a.mbid, a.name, r.group_mbid, r.title,
                EXISTS (SELECT 1 FROM tracks t WHERE t.release_id = r.id AND t.status = 'owned')
           FROM releases r JOIN artists a ON a.id = r.artist_id
          WHERE a.mbid IS NOT NULL",
    )?;
    let mut by_id: BTreeMap<String, Artist> = BTreeMap::new();
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, bool>(4)?,
        ))
    })?;
    for row in rows {
        let (mbid, name, group, title, owned) = row?;
        let artist = by_id.entry(mbid.clone()).or_insert_with(|| Artist {
            mbid,
            name,
            owned: HashSet::new(),
            gone: HashSet::new(),
            gone_titles: Vec::new(),
        });
        match (group, owned) {
            (Some(g), true) => {
                artist.owned.insert(g);
            }
            (Some(g), false) => {
                artist.gone.insert(g);
            }
            (None, false) => artist.gone_titles.push(title),
            // Owned but not identified: nothing to compare with.
            (None, true) => {}
        }
    }
    let mut artists: Vec<Artist> = by_id
        .into_values()
        .filter(|a| !a.owned.is_empty() && a.mbid != VARIOUS)
        .collect();
    artists.sort_by_key(|a| a.name.to_lowercase());
    Ok(artists)
}

/// MusicBrainz's "Various Artists".
const VARIOUS: &str = "89ad4ac3-39f7-470e-963a-56509c546377";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reissues_are_not_new_albums() {
        assert!(is_reissue("Leveler: 10th Anniversary Edition"));
        assert!(is_reissue("Demo"));
        assert!(!is_reissue("Death Below"));
    }
}
