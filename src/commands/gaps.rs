//! Studio albums you lack by artists whose albums you mostly have: what to
//! look for, new releases included. Albums you had and let go are listed
//! too, marked: often they went for being badly ripped or low quality.

use anyhow::Result;
use rusqlite::Connection;
use std::collections::{BTreeMap, HashSet};

use crate::musicbrainz::Client;

struct Artist {
    mbid: String,
    name: String,
    owned: HashSet<String>,
    gone: HashSet<String>,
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
        if have < 2 || (have as f64) < share * studio.len() as f64 {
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
        println!("\n{} ({have} of {})", artist.name, studio.len());
        for g in missing {
            let date = g.first_release_date.clone().unwrap_or_default();
            let year = date.get(..4).unwrap_or("????");
            let note = if artist.gone.contains(&g.id) {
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
        "SELECT a.mbid, a.name, r.group_mbid,
                EXISTS (SELECT 1 FROM tracks t WHERE t.release_id = r.id AND t.status = 'owned')
           FROM releases r JOIN artists a ON a.id = r.artist_id
          WHERE a.mbid IS NOT NULL AND r.group_mbid IS NOT NULL",
    )?;
    let mut by_id: BTreeMap<String, Artist> = BTreeMap::new();
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, bool>(3)?,
        ))
    })?;
    for row in rows {
        let (mbid, name, group, owned) = row?;
        let artist = by_id.entry(mbid.clone()).or_insert_with(|| Artist {
            mbid,
            name,
            owned: HashSet::new(),
            gone: HashSet::new(),
        });
        if owned {
            artist.owned.insert(group);
        } else {
            artist.gone.insert(group);
        }
    }
    let mut artists: Vec<Artist> = by_id
        .into_values()
        .filter(|a| a.owned.len() >= 2 && a.mbid != VARIOUS)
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
