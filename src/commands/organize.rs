//! Give every identified song its place in the library folder:
//!
//!   Artist/Artist - Year - Album/NN Title.ext     (1-NN, 2-NN on several discs)
//!   Artist/Singles/Title.ext                      singles, songs without album
//!   Varios/Year - Album/NN Title.ext              various-artist compilations
//!
//!   Uncatalogued/Artist/Artist - Year - Album/<file>   not on MusicBrainz
//!
//! Names come from the catalog, so run `apply` first. Songs MusicBrainz does
//! not know are filed by their own tags under Uncatalogued, keeping their
//! file names and every file beside them (covers, tabs, notes). Elsewhere
//! folders end up holding songs only: covers belong inside the songs
//! (`binyl write` puts them there), so images, playlists, desktop.ini and
//! the like go to binyl's bin, from where they can be taken back. The
//! catalog follows every move, so the history is kept.

use anyhow::{Context, Result};
use rusqlite::{Connection, params};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::commands::write::with_featured;
use crate::{covers, tags};

struct Song {
    track_id: String,
    from: PathBuf,
    to: PathBuf,
    /// Not on MusicBrainz: filed under Uncatalogued, its folder's other
    /// files going along.
    uncatalogued: bool,
}

/// Where songs MusicBrainz does not know go, with everything beside them.
const UNCATALOGUED: &str = "Uncatalogued";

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
    let (songs, mut left, managed) = plan(conn, &root, only)?;
    let sweep = sweep(&root, &songs, &managed, only.trim().is_empty())?;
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
    if !sweep.bin.is_empty() {
        println!("\nOther files, to the bin:");
        let mut by_dir: BTreeMap<&Path, Vec<String>> = BTreeMap::new();
        for f in &sweep.bin {
            by_dir
                .entry(f.parent().unwrap_or(&root))
                .or_default()
                .push(f.file_name().unwrap_or_default().to_string_lossy().into());
        }
        for (dir, names) in by_dir {
            let shown = names.iter().take(4).cloned().collect::<Vec<_>>().join(", ");
            let more = if names.len() > 4 {
                format!(" … +{}", names.len() - 4)
            } else {
                String::new()
            };
            println!("  {}: {shown}{more}", home(dir));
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
        // Covers, tabs, notes: kept with their uncatalogued songs.
        for (from, to) in &extras {
            if move_file(from, to).is_ok()
                && let Some(dir) = from.parent()
            {
                touched_dirs.insert(dir.to_path_buf());
            }
        }
        let bin = bin_folder()?;
        let top = root.parent().unwrap_or(&root);
        for file in &sweep.bin {
            let to = bin.join(file.strip_prefix(top).unwrap_or(file));
            if move_file(file, &to).is_ok()
                && let Some(dir) = file.parent()
            {
                touched_dirs.insert(dir.to_path_buf());
            }
        }
        if !sweep.bin.is_empty() {
            println!("\nOther files are in {}", bin.display());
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
        // Deepest first, so a folder whose subfolders go empties too.
        let mut dirs: Vec<&PathBuf> = touched_dirs.iter().collect();
        dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        for dir in dirs {
            remove_empty(dir, &root);
        }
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
            "{} song(s) and {} file(s) beside uncatalogued ones would move, {} other file(s) go to the bin. Nothing moved (--dry-run).",
            songs.len(),
            extras.len(),
            sweep.bin.len()
        );
    } else {
        println!(
            "{moved} song(s) and {} file(s) beside uncatalogued ones moved, {} other file(s) to the bin.",
            extras.len(),
            sweep.bin.len()
        );
    }
    if !sweep.need_covers.is_empty() {
        println!(
            "{} folder(s) keep their images: some songs in them have no cover yet. \
             Run `binyl write` first, e.g. {}",
            sweep.need_covers.len(),
            home(&sweep.need_covers[0])
        );
    }
    println!(
        "{} already in place, {} without a name to file them by (left where they are).",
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

/// Songs to move, why the rest stay, and every song organize looks after
/// (moving or already in place), keyed by its current path.
fn plan(
    conn: &Connection,
    root: &Path,
    only: &str,
) -> Result<(Vec<Song>, Left, HashMap<PathBuf, bool>)> {
    let mut stmt = conn.prepare(
        "SELECT t.id, f.path, t.title, t.disc_no, t.track_no, r.id, r.title, r.year,
                r.disc_total, r.release_type, COALESCE(ra.mbid, ra.name), r.group_mbid,
                (SELECT COALESCE(a.mbid, a.name) FROM track_artists ta JOIN artists a ON a.id = ta.artist_id
                  WHERE ta.track_id = t.id AND ta.role = 'main' ORDER BY ta.position LIMIT 1),
                (SELECT group_concat(name, ' & ') FROM (
                   SELECT a.name FROM track_artists ta JOIN artists a ON a.id = ta.artist_id
                    WHERE ta.track_id = t.id AND ta.role = 'featured' ORDER BY ta.position)),
                (SELECT COUNT(*) FROM tracks o WHERE o.release_id = t.release_id AND o.status = 'owned'),
                f.has_embedded_cover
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
        bool,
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
                r.get(15)?,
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
    let mut managed = HashMap::new();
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
        has_cover,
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
        // MusicBrainz does not know it: file it by its own tags, under
        // Uncatalogued, keeping the file's name (its tags are unchecked).
        let uncatalogued = group.is_none();

        let to = if uncatalogued {
            let base = root.join(UNCATALOGUED);
            // A single goes under its first main artist ("Axere"), not the
            // whole credit ("Axere & Drumglass").
            let artist = if is_single {
                artist
                    .clone()
                    .or(album_artist.clone())
                    .map(|a| first_artist(&a).to_string())
            } else {
                album_artist.clone().or(artist.clone())
            };
            match (&artist, &album) {
                (Some(artist), Some(album)) if !is_single => {
                    let artist = safe(artist);
                    let year = year.map(|y| format!("{y} - ")).unwrap_or_default();
                    base.join(&artist)
                        .join(safe(&format!("{artist} - {year}{album}")))
                        .join(&old_name)
                }
                (Some(artist), _) => base.join(safe(artist)).join("Singles").join(&old_name),
                // No tags to go by: its folder's name will do, unless that
                // is the library itself or a top folder ("Para Clasificar").
                _ if from.starts_with(&base) => from.clone(),
                _ => {
                    let named = from
                        .parent()
                        .filter(|p| *p != root && p.parent() != root.parent())
                        .and_then(|p| p.file_name());
                    match named {
                        Some(name) => base.join(safe(&name.to_string_lossy())).join(&old_name),
                        None => base.join(&old_name),
                    }
                }
            }
        } else if is_single {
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
        if !uncatalogued {
            managed.insert(from.clone(), has_cover);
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
        songs.push(Song {
            track_id,
            from,
            to,
            uncatalogued,
        });
    }
    Ok((songs, left, managed))
}

struct Sweep {
    /// Files that are not songs, in folders left with only songs binyl
    /// looks after.
    bin: Vec<PathBuf>,
    /// Folders whose images wait: a song in them has no cover of its own.
    need_covers: Vec<PathBuf>,
}

/// Which non-song files to clear: in the folders songs leave or arrive in,
/// and, unless the run is narrowed with --only, every folder of the library.
/// A folder holding a song binyl does not look after keeps everything.
fn sweep(
    root: &Path,
    songs: &[Song],
    managed: &HashMap<PathBuf, bool>,
    whole: bool,
) -> Result<Sweep> {
    let top = root.parent().unwrap_or(root);
    let mut dirs: HashSet<PathBuf> = HashSet::new();
    let add_tree = |dir: &Path, dirs: &mut HashSet<PathBuf>| {
        // "Para Clasificar" itself: only its own files, not its albums.
        if dir.parent() == Some(top) && dir != root {
            dirs.insert(dir.to_path_buf());
            return;
        }
        for e in walkdir::WalkDir::new(dir)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            if e.file_type().is_dir() {
                dirs.insert(e.into_path());
            }
        }
    };
    if whole {
        add_tree(root, &mut dirs);
    }
    for s in songs {
        for dir in [s.from.parent(), s.to.parent()].into_iter().flatten() {
            if dir.is_dir() {
                add_tree(dir, &mut dirs);
            }
        }
    }
    let mut dirs: Vec<PathBuf> = dirs.into_iter().collect();
    dirs.sort();
    let mut out = Sweep {
        bin: Vec::new(),
        need_covers: Vec::new(),
    };
    for dir in dirs {
        // Everything under Uncatalogued is kept as it is.
        if dir.starts_with(root.join(UNCATALOGUED)) {
            continue;
        }
        let mut others = Vec::new();
        let (mut foreign, mut coverless) = (false, false);
        for entry in std::fs::read_dir(&dir)?.flatten() {
            let path = entry.path();
            if !entry.file_type().is_ok_and(|t| t.is_file()) {
                continue;
            }
            if tags::is_audio(&path) {
                match managed.get(&path) {
                    Some(has_cover) => coverless |= !has_cover,
                    None => foreign = true,
                }
            } else {
                others.push(path);
            }
        }
        if foreign || others.is_empty() {
            continue;
        }
        if coverless && others.iter().any(|p| covers::is_image(p)) {
            out.need_covers.push(dir);
            continue;
        }
        out.bin.extend(others);
    }
    out.bin.sort();
    Ok(out)
}

/// A fresh folder in binyl's bin, beside the catalog, for this run's files.
fn bin_folder() -> Result<PathBuf> {
    let db = crate::db::default_path()?;
    Ok(db
        .parent()
        .unwrap_or(Path::new("."))
        .join("bin")
        .join(chrono::Local::now().format("%Y-%m-%d %H%M%S").to_string()))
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

/// "Axere & Drumglass", "A feat. B", "A, B": the first named. Credits
/// MusicBrainz did not split come as one string.
fn first_artist(credit: &str) -> &str {
    let lower = credit.to_lowercase();
    [" & ", ", ", " feat. ", " feat ", " ft. ", " x "]
        .iter()
        .filter_map(|sep| lower.find(sep))
        .min()
        .map(|i| credit[..i].trim())
        .filter(|a| !a.is_empty())
        .unwrap_or(credit)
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

/// Whatever sits beside uncatalogued songs (covers, tabs, notes, other
/// folders) goes along when all the songs of their folder go to one same
/// place. Nothing of theirs goes to the bin.
fn companions(songs: &[Song]) -> Result<Vec<(PathBuf, PathBuf)>> {
    let mut targets: HashMap<&Path, HashSet<&Path>> = HashMap::new();
    let mut moving: HashSet<&Path> = HashSet::new();
    let mut catalogued: HashSet<&Path> = HashSet::new();
    for s in songs {
        if let (Some(from), Some(to)) = (s.from.parent(), s.to.parent()) {
            if s.uncatalogued {
                targets.entry(from).or_default().insert(to);
            } else {
                catalogued.insert(from);
            }
            moving.insert(&s.from);
        }
    }
    let mut out = Vec::new();
    for (dir, to) in targets {
        if to.len() != 1 || catalogued.contains(dir) {
            continue;
        }
        let to = to.into_iter().next().unwrap_or(dir);
        if to == dir || to.ends_with("Singles") {
            continue;
        }
        let mut others = Vec::new();
        let mut audio_left = false;
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if tags::is_audio(&path) {
                audio_left |= !moving.contains(path.as_path());
            } else {
                others.push(path);
            }
        }
        if audio_left {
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
    if std::fs::rename(from, to).is_err() {
        // Another disk: copy, then remove.
        std::fs::copy(from, to).context("could not move")?;
        std::fs::remove_file(from).context("could not move")?;
    }
    Ok(())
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
    fn singles_go_under_their_first_artist() {
        assert_eq!(first_artist("Axere & Drumglass"), "Axere");
        assert_eq!(
            first_artist("Drumglass & Axere & The Pharmacist Music"),
            "Drumglass"
        );
        assert_eq!(first_artist("Eminem feat. Rihanna"), "Eminem");
        assert_eq!(first_artist("Metallica"), "Metallica");
    }

    #[test]
    fn compilations_are_recognised() {
        assert!(is_various("Various Artists") && is_various("Varios"));
        assert!(!is_various("Metallica"));
    }
}
