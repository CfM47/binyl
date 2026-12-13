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

pub fn run(conn: &Connection, share: f64, since: i32) -> Result<()> {
    let artists = artists(conn)?;
    eprintln!(
        "asking MusicBrainz for the albums of {} artist(s)…",
        artists.len()
    );
    let mut client = Client::new(conn)?;
    let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
    let (mut shown, mut lacking, mut new) = (0, 0, 0);
    for (i, artist) in artists.iter().enumerate() {
        eprint!("\r{}/{}", i + 1, artists.len());
        let albums = match client.artist_albums(&artist.mbid) {
            Ok(a) => a,
            Err(e) => {
                eprintln!("\r{}: {e:#}", artist.name);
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
        eprint!("\r");
        let had_note = if had > 0 {
            format!(", had {had} more")
        } else {
            String::new()
        };
        println!(
            "\n{} (have {have} of {}{had_note})",
            artist.name,
            studio.len()
        );
        for g in missing {
            let date = g.first_release_date.clone().unwrap_or_default();
            let year = date.get(..4).unwrap_or("????");
            let note = if artist.had(g) {
                " (you had it)"
            } else if !date.is_empty() && date > today {
                " (coming)"
            } else if year.parse::<i32>().is_ok_and(|y| y >= since) {
                new += 1;
                " (new)"
            } else {
                ""
            };
            lacking += 1;
            println!("  {year}  {}{note}", g.title);
        }
    }
    eprintln!("\r");
    println!(
        "\n{lacking} album(s) to look for from {shown} artist(s), {new} of them since {since}."
    );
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
