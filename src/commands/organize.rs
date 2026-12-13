//! Give every identified song its place in the library folder:
//!
//!   Artist/Artist - Year - Album/NN Title.ext     (1-NN, 2-NN on several discs)
//!   Artist/Singles/Title.ext                      singles, songs without album
//!   Varios/Year - Album/NN Title.ext              various-artist compilations
//!
//! Names come from the catalog, so run `apply` first. Releases binyl could
//! not identify stay where they are. Covers and other files of a folder go
//! along when all its songs go to the same place. The catalog follows every
//! move, so the history is kept.

use anyhow::{Context, Result};
use rusqlite::{Connection, params};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::commands::write::with_featured;
use crate::tags;

struct Song {
    track_id: String,
    from: PathBuf,
    to: PathBuf,
}

/// Why a song is not moved, for the summary.
#[derive(Default)]
struct Left {
    unidentified: usize,
    in_place: usize,
    clash: Vec<(PathBuf, PathBuf)>,
}

pub fn run(conn: &Connection, root: &Path, only: &str, dry_run: bool) -> Result<()> {
    std::fs::create_dir_all(root).ok();
    let root = root
        .canonicalize()
        .with_context(|| format!("no folder {}", root.display()))?;
    let (songs, mut left) = plan(conn, &root, only)?;
    let extras = companions(&songs)?;

    // Grouped by destination, so a folder reads as one album.
    let mut by_folder: BTreeMap<PathBuf, Vec<(&Path, &Path)>> = BTreeMap::new();
    for s in &songs {
        by_folder
            .entry(s.to.parent().unwrap_or(&root).to_path_buf())
            .or_default()
            .push((&s.from, &s.to));
    }
    for (from, to) in &extras {
        by_folder
            .entry(to.parent().unwrap_or(&root).to_path_buf())
            .or_default()
            .push((from, to));
    }
    let home = |p: &Path| {
        p.strip_prefix(root.parent().unwrap_or(&root))
            .unwrap_or(p)
            .display()
            .to_string()
    };
    for (folder, moves) in &by_folder {
        println!("\n{}", home(folder));
        for (from, to) in moves {
            let name = to
                .file_name()
                .map(|n| n.to_string_lossy())
                .unwrap_or_default();
            println!("  {name:<50} ← {}", home(from));
        }
    }

    let mut moved = 0;
    let mut touched_dirs = HashSet::new();
    if !dry_run {
        for s in &songs {
            match move_file(&s.from, &s.to) {
                Ok(()) => {
                    conn.execute(
                        "UPDATE files SET path = ?2 WHERE track_id = ?1",
                        params![s.track_id, s.to.to_string_lossy()],
                    )?;
                    if let Some(dir) = s.from.parent() {
                        touched_dirs.insert(dir.to_path_buf());
                    }
                    moved += 1;
                }
                Err(e) => left
                    .clash
                    .push((s.from.clone(), PathBuf::from(format!("{e:#}")))),
            }
        }
        for (from, to) in &extras {
            if move_file(from, to).is_ok()
                && let Some(dir) = from.parent()
            {
                touched_dirs.insert(dir.to_path_buf());
            }
        }
        conn.execute(
            "UPDATE releases SET folder = (
                SELECT MIN(rtrim(rtrim(f.path, replace(f.path, '/', '')), '/')) FROM tracks t
                  JOIN files f ON f.track_id = t.id
                 WHERE t.release_id = releases.id AND t.status = 'owned')
             WHERE EXISTS (SELECT 1 FROM tracks t
                            WHERE t.release_id = releases.id AND t.status = 'owned')",
            [],
        )?;
        for dir in &touched_dirs {
            remove_empty(dir, &root);
        }
        // Covers that could not follow (the new folder already had one by
        // that name) keep their old folder alive: point them out.
        let mut leftovers: Vec<&PathBuf> = touched_dirs
            .iter()
            .filter(|d| d.is_dir() && !has_audio(d))
            .collect();
        leftovers.sort();
        if !leftovers.is_empty() {
            println!("\nFolders left with no songs, only other files (check and delete by hand):");
            for dir in leftovers {
                println!("  {}", home(dir));
            }
        }
    }

    println!();
    if dry_run {
        println!(
            "{} song(s) and {} other file(s) would move. Nothing moved (--dry-run).",
            songs.len(),
            extras.len()
        );
    } else {
        println!("{moved} song(s) and their folders' other files moved.");
    }
    println!(
        "{} already in place, {} in releases not identified (left where they are).",
        left.in_place, left.unidentified
    );
    if !left.clash.is_empty() {
        println!("{} not moved:", left.clash.len());
        for (from, why) in left.clash.iter().take(30) {
            println!("  {} ({})", home(from), why.display());
        }
        if left.clash.len() > 30 {
            println!("  … and {} more", left.clash.len() - 30);
        }
    }
    Ok(())
}

fn plan(conn: &Connection, root: &Path, only: &str) -> Result<(Vec<Song>, Left)> {
    let mut stmt = conn.prepare(
        "SELECT t.id, f.path, t.title, t.disc_no, t.track_no, r.id, r.title, r.year,
                r.disc_total, r.release_type, COALESCE(ra.mbid, ra.name), r.group_mbid,
                (SELECT COALESCE(a.mbid, a.name) FROM track_artists ta JOIN artists a ON a.id = ta.artist_id
                  WHERE ta.track_id = t.id AND ta.role = 'main' ORDER BY ta.position LIMIT 1),
                (SELECT group_concat(name, ' & ') FROM (
                   SELECT a.name FROM track_artists ta JOIN artists a ON a.id = ta.artist_id
                    WHERE ta.track_id = t.id AND ta.role = 'featured' ORDER BY ta.position)),
                (SELECT COUNT(*) FROM tracks o WHERE o.release_id = t.release_id AND o.status = 'owned')
           FROM tracks t
           JOIN files f ON f.track_id = t.id
           LEFT JOIN releases r ON r.id = t.release_id
           LEFT JOIN artists ra ON ra.id = r.artist_id
          WHERE t.status = 'owned'
          ORDER BY f.path",
    )?;
    type Row = (
        String,
        String,
        Option<String>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<String>,
        Option<i64>,
        Option<i64>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        i64,
    );
    let rows: Vec<Row> = stmt
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
                r.get(9)?,
                r.get(10)?,
                r.get(11)?,
                r.get(12)?,
                r.get(13)?,
                r.get(14)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;

    let names = artist_names(conn)?;
    // Rows carry an artist's MusicBrainz id when known, else its name.
    let folder_name = |key: Option<String>| key.map(|k| names.get(&k).cloned().unwrap_or(k));
    let words: Vec<String> = only.split_whitespace().map(str::to_lowercase).collect();
    let mut left = Left::default();
    let mut songs = Vec::new();
    let mut taken: HashMap<PathBuf, PathBuf> = HashMap::new();
    for (
        track_id,
        path,
        title,
        disc,
        number,
        release,
        album,
        year,
        discs,
        kind,
        album_artist,
        group,
        artist,
        featured,
        owned_here,
    ) in rows
    {
        let from = PathBuf::from(&path);
        let ext = from
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let old_name = from
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let title = title.map(|t| with_featured(&t, featured.as_deref()));
        let (artist, album_artist) = (folder_name(artist), folder_name(album_artist));
        // A lone song matched to an album or compilation is a song you have
        // on its own, not the album: file it with the artist's singles.
        let is_single = release.is_none()
            || kind.as_deref().is_some_and(|k| k.starts_with("Single"))
            || owned_here == 1;

        let to = if is_single {
            let (Some(artist), Some(title)) = (artist.or(album_artist.clone()), title.as_ref())
            else {
                left.unidentified += 1;
                continue;
            };
            if release.is_some() && group.is_none() {
                left.unidentified += 1;
                continue;
            }
            root.join(safe(&artist))
                .join("Singles")
                .join(format!("{}.{ext}", safe(title)))
        } else {
            let (Some(album), Some(album_artist), Some(_)) = (&album, &album_artist, &group) else {
                left.unidentified += 1;
                continue;
            };
            let year = year.map(|y| format!("{y} - ")).unwrap_or_default();
            let folder = if is_various(album_artist) {
                root.join("Varios").join(safe(&format!("{year}{album}")))
            } else {
                let artist = safe(album_artist);
                root.join(&artist)
                    .join(safe(&format!("{artist} - {year}{album}")))
            };
            let name = match (number, title.as_ref()) {
                (Some(n), Some(t)) if discs.unwrap_or(1) > 1 => {
                    format!("{}-{n:02} {}.{ext}", disc.unwrap_or(1), safe(t))
                }
                (Some(n), Some(t)) => format!("{n:02} {}.{ext}", safe(t)),
                // A bonus file the match left alone keeps its own name.
                _ => old_name.clone(),
            };
            folder.join(name)
        };

        if !words.is_empty() {
            let haystack = format!("{} {}", path, to.display()).to_lowercase();
            if !words.iter().all(|w| haystack.contains(w.as_str())) {
                continue;
            }
        }
        if to == from {
            left.in_place += 1;
            continue;
        }
        if let Some(first) = taken.get(&to) {
            left.clash.push((
                from,
                PathBuf::from(format!("same name as {}", first.display())),
            ));
            continue;
        }
        if to.exists() {
            left.clash
                .push((from, PathBuf::from("a different file is already there")));
            continue;
        }
        taken.insert(to.clone(), from.clone());
        songs.push(Song { track_id, from, to });
    }
    Ok((songs, left))
}

/// One folder per artist, however their name is spelled on each release:
/// the spelling most of their albums use wins ("Korn" over "KoЯn"), keyed by
/// MusicBrainz id.
fn artist_names(conn: &Connection) -> Result<HashMap<String, String>> {
    let mut stmt = conn.prepare(
        "SELECT a.mbid, r.artist_credit, COUNT(*) FROM releases r
           JOIN artists a ON a.id = r.artist_id
          WHERE a.mbid IS NOT NULL AND r.artist_credit IS NOT NULL AND r.group_mbid IS NOT NULL
          GROUP BY 1, 2 ORDER BY 3 DESC, 2",
    )?;
    let mut names = HashMap::new();
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (mbid, credit) = row?;
        names.entry(mbid).or_insert(credit);
    }
    // Artists known only by name, or only on single tracks.
    let mut stmt = conn.prepare("SELECT mbid, name FROM artists WHERE mbid IS NOT NULL")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (mbid, name) = row?;
        names.entry(mbid).or_insert(name);
    }
    Ok(names)
}

fn is_various(artist: &str) -> bool {
    matches!(
        artist.to_lowercase().as_str(),
        "various artists" | "varios" | "various" | "va"
    )
}

/// A name that works on any disk the library may be copied to: no slashes
/// or characters Windows refuses, no trailing dot or space.
fn safe(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter_map(|c| match c {
            '/' | '\\' | ':' | '|' => Some('-'),
            '?' | '*' | '"' | '<' | '>' => None,
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = cleaned.trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        "_".into()
    } else {
        trimmed.to_string()
    }
}

/// Covers, cue sheets and the like follow their folder when every song in
/// it goes to one same new folder; otherwise they stay.
fn companions(songs: &[Song]) -> Result<Vec<(PathBuf, PathBuf)>> {
    let mut targets: HashMap<&Path, HashSet<&Path>> = HashMap::new();
    let mut moving: HashSet<&Path> = HashSet::new();
    for s in songs {
        if let (Some(from), Some(to)) = (s.from.parent(), s.to.parent()) {
            targets.entry(from).or_default().insert(to);
            moving.insert(&s.from);
        }
    }
    let mut out = Vec::new();
    for (dir, to) in targets {
        if to.len() != 1 {
            continue;
        }
        let to = to.into_iter().next().unwrap_or(dir);
        let mut others = Vec::new();
        let mut audio_left = false;
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                continue;
            }
            if tags::is_audio(&path) {
                audio_left |= !moving.contains(path.as_path());
            } else {
                others.push(path);
            }
        }
        // Singles share a folder; one song's cover would claim it for all.
        if audio_left || to == dir || to.ends_with("Singles") {
            continue;
        }
        for path in others {
            if let Some(name) = path.file_name() {
                let dest = to.join(name);
                if !dest.exists() {
                    out.push((path, dest));
                }
            }
        }
    }
    out.sort();
    Ok(out)
}

fn has_audio(dir: &Path) -> bool {
    walkdir::WalkDir::new(dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .any(|e| e.file_type().is_file() && tags::is_audio(e.path()))
}

fn move_file(from: &Path, to: &Path) -> Result<()> {
    if to.exists() {
        anyhow::bail!("a different file is already there");
    }
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::rename(from, to).context("could not move")
}

/// Remove folders left empty, upwards, never the library root nor the
/// top-level folders beside it ("Para Clasificar").
fn remove_empty(dir: &Path, root: &Path) {
    let top = root.parent().unwrap_or(root);
    let mut dir = dir.to_path_buf();
    while dir != root && dir.parent().is_some_and(|p| p != top) && dir.starts_with(top) {
        if std::fs::remove_dir(&dir).is_err() {
            break;
        }
        match dir.parent() {
            Some(p) => dir = p.to_path_buf(),
            None => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_survive_any_disk() {
        assert_eq!(safe("Last Caress / Green Hell"), "Last Caress - Green Hell");
        assert_eq!(safe("Garage Inc."), "Garage Inc");
        assert_eq!(safe("Am I Evil?"), "Am I Evil");
        assert_eq!(safe("...And Justice for All"), "...And Justice for All");
        assert_eq!(safe("AC/DC"), "AC-DC");
    }

    #[test]
    fn compilations_are_recognised() {
        assert!(is_various("Various Artists") && is_various("Varios"));
        assert!(!is_various("Metallica"));
    }
}
