//! Browse the hierarchy: artists, then one artist's releases.

use anyhow::Result;
use rusqlite::Connection;

use crate::ui::{self, fit};

struct ArtistRow {
    id: i64,
    name: String,
    releases: i64,
    tracks: i64,
}

impl std::fmt::Display for ArtistRow {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{} ({} releases)", self.name, self.releases)
    }
}

/// Artists credited on a release or as a track's main artist; featured-only
/// guests are left out so the list reads like a record shelf.
fn artists(conn: &Connection, filter: &str) -> Result<Vec<ArtistRow>> {
    let mut stmt = conn.prepare(
        "SELECT a.id, a.name,
            (SELECT COUNT(*) FROM releases r WHERE r.artist_id = a.id),
            (SELECT COUNT(DISTINCT ta.track_id) FROM track_artists ta
               JOIN tracks t ON t.id = ta.track_id
              WHERE ta.artist_id = a.id AND ta.role = 'main' AND t.status = 'owned')
         FROM artists a
         WHERE a.name LIKE '%' || ?1 || '%'
           AND (EXISTS (SELECT 1 FROM releases r WHERE r.artist_id = a.id)
                OR EXISTS (SELECT 1 FROM track_artists ta
                            WHERE ta.artist_id = a.id AND ta.role = 'main'))
         ORDER BY a.name COLLATE NOCASE",
    )?;
    let rows = stmt
        .query_map([filter], |r| {
            Ok(ArtistRow {
                id: r.get(0)?,
                name: r.get(1)?,
                releases: r.get(2)?,
                tracks: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

pub fn run(conn: &Connection, artist: Option<&str>) -> Result<()> {
    match artist {
        None => {
            let rows = artists(conn, "")?;
            println!("{}  {:>8}  {:>6}", fit("ARTIST", 40), "RELEASES", "TRACKS");
            for a in &rows {
                println!("{}  {:>8}  {:>6}", fit(&a.name, 40), a.releases, a.tracks);
            }
            println!("\n{} artist(s)", rows.len());
        }
        Some(query) => {
            // An exact name wins over the substring matches it is part of.
            let mut rows = artists(conn, query)?;
            if let Some(pos) = rows.iter().position(|a| a.name.eq_ignore_ascii_case(query)) {
                rows = vec![rows.swap_remove(pos)];
            }
            let artist = ui::pick("Artist:", rows)?;
            releases(conn, &artist)?;
        }
    }
    Ok(())
}

fn releases(conn: &Connection, artist: &ArtistRow) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT r.year, r.title, COUNT(t.id),
                CASE WHEN COALESCE(r.disc_total, 1) <= 1
                      AND COUNT(DISTINCT COALESCE(t.disc_no, 1)) <= 1
                     THEN r.track_total END,
                r.genre
           FROM releases r LEFT JOIN tracks t ON t.release_id = r.id AND t.status = 'owned'
          WHERE r.artist_id = ?1
          GROUP BY r.id ORDER BY r.year, r.title",
    )?;
    println!("{}\n", artist.name);
    println!(
        "{}  {}  {:>6}  GENRE",
        fit("YEAR", 4),
        fit("RELEASE", 48),
        "TRACKS"
    );
    let rows = stmt.query_map([artist.id], |r| {
        Ok((
            r.get::<_, Option<i64>>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, Option<i64>>(3)?,
            r.get::<_, Option<String>>(4)?,
        ))
    })?;
    for row in rows {
        let (year, title, have, total, genre) = row?;
        let count = match total {
            Some(t) if t != have => format!("{have}/{t}"),
            _ => have.to_string(),
        };
        println!(
            "{}  {}  {:>6}  {}",
            fit(&year.map(|y| y.to_string()).unwrap_or_default(), 4),
            fit(&title, 48),
            count,
            genre.unwrap_or_default()
        );
    }
    println!("\n{} track(s) as main artist", artist.tracks);
    Ok(())
}
