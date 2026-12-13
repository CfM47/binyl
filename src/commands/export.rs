//! The catalog's history and decisions as one small tab-separated file,
//! `ledger.tsv`, for git. Only what nothing else can give back is kept:
//!
//! - which songs you have and had, when each came and went (for songs you
//!   no longer have, also their title, artist and album: no file is left to
//!   read them from);
//! - which MusicBrainz release each album is, and what was decided about it;
//! - the copies on other disks.
//!
//! Tags, lengths, bitrates and MusicBrainz' answers are left out: `binyl
//! import` reads them again from the files (a scan) and from MusicBrainz
//! (by the release ids kept here, so no searching or reviewing again).
//!
//! Lines, always in the same order:
//!
//! ```text
//! R  <library folder>                       paths below are relative to it
//! A  <status> <release> <group> <year> <type> <artist> <title>
//! S  <added> <path>                         a song you have, in the album above
//! G  <added> <gone> <why> <disc> <track> <path> <title> <artist>   one you had
//! M  <id> <name> <path> <source> <synced> <files> <bytes>         a copy
//! ```

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::db;
use crate::matcher;
use crate::musicbrainz::Client;

const FILE: &str = "ledger.tsv";
const HEADER: &str = "# binyl ledger 1";
/// Why most songs went; left blank in the file.
const MISSING: &str = "file missing on rescan";

pub fn run(conn: &Connection, dir: &Path, commit: bool) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("could not create {}", dir.display()))?;
    let home = home();
    let root = library_root(conn)?;
    let text = render(conn, &root, &home)?;
    let path = dir.join(FILE);
    let part = dir.join(format!("{FILE}.part"));
    std::fs::write(&part, &text)?;
    std::fs::rename(&part, &path)?;

    let (owned, gone): (i64, i64) = conn.query_row(
        "SELECT COUNT(*) FILTER (WHERE status = 'owned'), COUNT(*) FILTER (WHERE status = 'gone')
           FROM tracks",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    println!(
        "{owned} song(s) owned, {gone} gone, written to {} ({}).",
        path.display(),
        crate::commands::sync::human(text.len() as u64)
    );
    if commit {
        git_commit(dir, &format!("{owned} owned, {gone} gone"))?;
    }
    Ok(())
}

/// The folder most songs you have live under: their deepest common folder.
fn library_root(conn: &Connection) -> Result<Option<PathBuf>> {
    let mut stmt = conn.prepare(
        "SELECT f.path FROM files f JOIN tracks t ON t.id = f.track_id WHERE t.status = 'owned'",
    )?;
    let mut common: Option<PathBuf> = None;
    for path in stmt.query_map([], |r| r.get::<_, String>(0))? {
        let path = PathBuf::from(path?);
        let parent = path.parent().unwrap_or(&path).to_path_buf();
        common = Some(match common {
            None => parent,
            Some(c) => c
                .ancestors()
                .find(|a| parent.starts_with(a))
                .unwrap_or(Path::new("/"))
                .to_path_buf(),
        });
    }
    Ok(common.filter(|c| c.components().count() > 1))
}

struct Album {
    line: String,
    sort: (String, i64, String, String),
    /// (path, line): by path, which the ledger keeps for every song.
    songs: Vec<(String, String)>,
}

fn render(conn: &Connection, root: &Option<PathBuf>, home: &str) -> Result<String> {
    let short = |p: &str| -> String {
        if let Some(root) = root
            && let Ok(rest) = Path::new(p).strip_prefix(root)
        {
            return rest.to_string_lossy().to_string();
        }
        tilde(p, home)
    };

    let mut albums: BTreeMap<Option<i64>, Album> = BTreeMap::new();
    let mut stmt = conn.prepare(
        "SELECT r.id, m.status, COALESCE(m.mbid, r.mbid), r.group_mbid, r.year, r.release_type,
                COALESCE(r.artist_credit, a.name), r.title
           FROM releases r
           LEFT JOIN artists a ON a.id = r.artist_id
           LEFT JOIN matches m ON m.release_id = r.id
          WHERE EXISTS (SELECT 1 FROM tracks t WHERE t.release_id = r.id)",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        let status: Option<String> = r.get(1)?;
        let mbid: Option<String> = r.get(2)?;
        let year: Option<i64> = r.get(4)?;
        let artist: Option<String> = r.get(6)?;
        let title: String = r.get(7)?;
        let line = fields(&[
            "A",
            status.as_deref().unwrap_or(""),
            mbid.as_deref().unwrap_or(""),
            r.get::<_, Option<String>>(3)?.as_deref().unwrap_or(""),
            &year.map(|y| y.to_string()).unwrap_or_default(),
            r.get::<_, Option<String>>(5)?.as_deref().unwrap_or(""),
            artist.as_deref().unwrap_or(""),
            &title,
        ]);
        let sort = (
            artist.unwrap_or_default().to_lowercase(),
            year.unwrap_or(0),
            title.to_lowercase(),
            mbid.unwrap_or_default(),
        );
        albums.insert(
            Some(id),
            Album {
                line,
                sort,
                songs: Vec::new(),
            },
        );
    }
    albums.insert(
        None,
        Album {
            line: "A".into(),
            sort: Default::default(),
            songs: Vec::new(),
        },
    );

    let mut stmt = conn.prepare(
        "SELECT t.release_id, t.status, t.added_at, t.gone_at, t.gone_reason, t.disc_no,
                t.track_no, f.path, t.title, t.artist_credit
           FROM tracks t LEFT JOIN files f ON f.track_id = t.id",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let release: Option<i64> = r.get(0)?;
        let status: String = r.get(1)?;
        let added: String = r.get(2)?;
        let disc: Option<i64> = r.get(5)?;
        let track: Option<i64> = r.get(6)?;
        let path = r
            .get::<_, Option<String>>(7)?
            .map(|p| short(&p))
            .unwrap_or_default();
        let line = if status == "owned" {
            fields(&["S", day(&added), &path])
        } else {
            let gone: Option<String> = r.get(3)?;
            let why: Option<String> = r.get(4)?;
            let num = |n: Option<i64>| n.map(|n| n.to_string()).unwrap_or_default();
            fields(&[
                "G",
                day(&added),
                gone.as_deref().map(day).unwrap_or(""),
                why.as_deref().filter(|w| *w != MISSING).unwrap_or(""),
                &num(disc),
                &num(track),
                &path,
                r.get::<_, Option<String>>(8)?.as_deref().unwrap_or(""),
                r.get::<_, Option<String>>(9)?.as_deref().unwrap_or(""),
            ])
        };
        if let Some(album) = albums.get_mut(&release) {
            album.songs.push((path, line));
        }
    }

    let mut ordered: Vec<Album> = albums
        .into_values()
        .filter(|a| !a.songs.is_empty())
        .collect();
    ordered.sort_by(|a, b| a.sort.cmp(&b.sort).then(a.line.cmp(&b.line)));

    let mut out = String::new();
    writeln!(out, "{HEADER}")?;
    if let Some(root) = root {
        writeln!(
            out,
            "{}",
            fields(&["R", &tilde(&root.to_string_lossy(), home)])
        )?;
    }
    for mut album in ordered {
        writeln!(out, "{}", album.line)?;
        album.songs.sort();
        for (_, line) in album.songs {
            writeln!(out, "{line}")?;
        }
    }
    let mut stmt = conn.prepare(
        "SELECT id, name, path, source, synced_at, files, bytes FROM mirrors ORDER BY name, id",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let text = |i: usize| -> rusqlite::Result<String> { r.get(i) };
        writeln!(
            out,
            "{}",
            fields(&[
                "M",
                &text(0)?,
                &text(1)?,
                &tilde(&text(2)?, home),
                &tilde(&text(3)?, home),
                &text(4)?,
                &r.get::<_, i64>(5)?.to_string(),
                &r.get::<_, i64>(6)?.to_string(),
            ])
        )?;
    }
    Ok(out)
}

/// An album's decision, waiting for the scan to show where its songs are.
struct Decided {
    release_id: i64,
    status: String,
    mbid: Option<String>,
    songs: Vec<String>,
}

/// Rebuild the catalog from a ledger, into an empty catalog: the songs and
/// their history, then a scan of the library for everything the files say,
/// then each album's MusicBrainz release, fetched by its id and applied.
pub fn import(conn: &mut Connection, dir: &Path, library: Option<&Path>) -> Result<()> {
    let path = if dir.is_dir() {
        dir.join(FILE)
    } else {
        dir.to_path_buf()
    };
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("no {}: is it a binyl export?", path.display()))?;
    if text.lines().next() != Some(HEADER) {
        bail!("{} is not a ledger this binyl can read", path.display());
    }
    let existing: i64 = conn.query_row(
        "SELECT (SELECT COUNT(*) FROM tracks) + (SELECT COUNT(*) FROM releases)",
        [],
        |r| r.get(0),
    )?;
    if existing > 0 {
        bail!("the catalog is not empty: point BINYL_DB at a new file, or move the old one away");
    }
    let home = home();
    let (root, decided, counts) = read_ledger(conn, &text, &path, &home)?;
    println!(
        "{} song(s) you have and {} you had, read from the ledger.",
        counts.0, counts.1
    );

    let library = library.map(Path::to_path_buf).or(root);
    match &library {
        Some(lib) if lib.is_dir() => crate::commands::scan::run(conn, lib, false)?,
        Some(lib) => println!("{} is not there: songs are not read again.", lib.display()),
        None => {}
    }
    decide(conn, decided)?;
    crate::commands::apply::without_asking(conn)?;
    println!("Catalog rebuilt. `binyl stats` and `binyl issues` show where it stands.");
    Ok(())
}

type Read = (Option<PathBuf>, Vec<Decided>, (usize, usize));

/// Songs, albums and copies into the catalog, as the ledger has them.
fn read_ledger(conn: &mut Connection, text: &str, path: &Path, home: &str) -> Result<Read> {
    let mut root: Option<PathBuf> = None;
    let mut decided: Vec<Decided> = Vec::new();
    let mut current: Option<i64> = None;
    let mut counts = (0, 0);
    let tx = conn.transaction()?;
    for (n, line) in text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        let get = |i: usize| f.get(i).copied().filter(|s| !s.is_empty());
        let num = |i: usize| get(i).and_then(|v| v.parse::<i64>().ok());
        let at = || format!("{} line {}", path.display(), n + 1);
        match f[0] {
            "R" => root = get(1).map(|r| PathBuf::from(untilde(r, home))),
            "A" => {
                let Some(title) = get(7) else {
                    current = None;
                    continue;
                };
                let artist = get(6).map(|a| db::artist_id(&tx, a)).transpose()?;
                tx.execute(
                    "INSERT INTO releases(artist_id, title, year, mbid, group_mbid, release_type)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![artist, title, num(4), get(2), get(3), get(5)],
                )
                .with_context(at)?;
                let id = tx.last_insert_rowid();
                current = Some(id);
                if let Some(status) = get(1) {
                    decided.push(Decided {
                        release_id: id,
                        status: status.to_string(),
                        mbid: get(2).map(str::to_string),
                        songs: Vec::new(),
                    });
                }
            }
            kind @ ("S" | "G") => {
                let owned = kind == "S";
                let id = uuid::Uuid::new_v4().to_string();
                let file = get(if owned { 2 } else { 6 })
                    .map(|p| full(p, &root, home))
                    .unwrap_or_default();
                let gone = |v: Option<&str>| if owned { None } else { v.map(str::to_string) };
                tx.execute(
                    "INSERT INTO tracks(id, release_id, status, added_at, gone_at, gone_reason,
                                        disc_no, track_no, title, artist_credit)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        id,
                        current,
                        if owned { "owned" } else { "gone" },
                        get(1).unwrap_or(""),
                        gone(get(2)),
                        gone(Some(get(3).unwrap_or(MISSING))),
                        if owned { None } else { num(4) },
                        if owned { None } else { num(5) },
                        gone(get(7)),
                        gone(get(8)),
                    ],
                )
                .with_context(at)?;
                // Who sang a song you had, as its credit says.
                if let (false, Some(credit)) = (owned, get(8)) {
                    let parsed = crate::credits::parse(credit, get(7));
                    let roles = parsed
                        .main
                        .iter()
                        .map(|n| (n, "main"))
                        .chain(parsed.featured.iter().map(|n| (n, "featured")));
                    for (position, (name, role)) in roles.enumerate() {
                        let artist = db::artist_id(&tx, name)?;
                        tx.execute(
                            "INSERT OR IGNORE INTO track_artists(track_id, artist_id, role, position)
                             VALUES (?1, ?2, ?3, ?4)",
                            params![id, artist, role, position as i64],
                        )?;
                    }
                }
                if !file.is_empty() {
                    let format = Path::new(&file)
                        .extension()
                        .map(|e| e.to_string_lossy().to_lowercase())
                        .unwrap_or_default();
                    // Size -1: the scan reads the file again and keeps the song.
                    tx.execute(
                        "INSERT OR IGNORE INTO files(track_id, path, format, size, mtime, scanned_at)
                         VALUES (?1, ?2, ?3, -1, -1, '')",
                        params![id, file, format],
                    )?;
                }
                if owned {
                    counts.0 += 1;
                    if let Some(d) = decided.last_mut()
                        && Some(d.release_id) == current
                    {
                        d.songs.push(id);
                    }
                } else {
                    counts.1 += 1;
                }
            }
            "M" => {
                tx.execute(
                    "INSERT OR REPLACE INTO mirrors(id, name, path, source, synced_at, files, bytes)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        get(1),
                        get(2),
                        untilde(get(3).unwrap_or(""), home),
                        untilde(get(4).unwrap_or(""), home),
                        get(5),
                        num(6).unwrap_or(0),
                        num(7).unwrap_or(0),
                    ],
                )
                .with_context(at)?;
            }
            other => bail!("{}: unknown line kind {other:?}", at()),
        }
    }
    tx.commit()?;
    Ok((root, decided, counts))
}

/// Each album's decision, on the album its songs ended up in after the scan,
/// with MusicBrainz' release fetched by id for the ones that were matched.
fn decide(conn: &Connection, decided: Vec<Decided>) -> Result<()> {
    let now = chrono::Utc::now().to_rfc3339();
    let mut client = Client::new(conn)?;
    let bar = crate::ui::progress(decided.len(), "fetching albums (MusicBrainz, 1 a second)");
    for d in decided {
        bar.inc(1);
        let mut release_id = d.release_id;
        if !d.songs.is_empty() {
            let marks = vec!["?"; d.songs.len()].join(",");
            let found: Option<i64> = conn
                .query_row(
                    &format!(
                        "SELECT release_id FROM tracks WHERE id IN ({marks}) AND status = 'owned'
                           AND release_id IS NOT NULL
                         GROUP BY release_id ORDER BY COUNT(*) DESC LIMIT 1"
                    ),
                    rusqlite::params_from_iter(&d.songs),
                    |r| r.get(0),
                )
                .optional()?;
            release_id = found.unwrap_or(release_id);
        }
        let exists: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM releases WHERE id = ?1)",
            [release_id],
            |r| r.get(0),
        )?;
        if !exists {
            continue;
        }
        let local = crate::commands::match_cmd::local_tracks(conn, release_id)?;
        let mut found = (0.0, "[]".to_string(), None);
        if let Some(mbid) = &d.mbid
            && !local.is_empty()
            && matches!(d.status.as_str(), "auto" | "accepted" | "pending")
        {
            match client.release(mbid) {
                Ok(remote) => {
                    let title: String = conn.query_row(
                        "SELECT title FROM releases WHERE id = ?1",
                        [release_id],
                        |r| r.get(0),
                    )?;
                    let scored = matcher::score(&title, &local, &remote);
                    found = (
                        scored.score,
                        serde_json::to_string(&scored.pairs)?,
                        Some(serde_json::to_string(&remote)?),
                    );
                }
                Err(e) => bar.suspend(|| {
                    println!(
                        "{}",
                        crate::ui::bad(format!("could not fetch {mbid}: {e:#}"))
                    )
                }),
            }
        }
        conn.execute(
            "INSERT OR REPLACE INTO matches(release_id, mbid, score, status, pairs_json,
                                            candidates, matched_at, release_json)
             VALUES (?1, ?2, ?3, ?4, ?5, '[]', ?6, ?7)",
            params![release_id, d.mbid, found.0, d.status, found.1, now, found.2],
        )?;
    }
    bar.finish_and_clear();
    Ok(())
}

/// A ledger path back to a full one: relative ones are under the library.
fn full(p: &str, root: &Option<PathBuf>, home: &str) -> String {
    if p.starts_with('/') || p.starts_with('~') {
        return untilde(p, home);
    }
    match root {
        Some(r) => r.join(p).to_string_lossy().to_string(),
        None => p.to_string(),
    }
}

/// Tab-separated, with tabs and line breaks inside values made spaces.
fn fields(values: &[&str]) -> String {
    let clean: Vec<String> = values
        .iter()
        .map(|v| v.replace(['\t', '\n', '\r'], " "))
        .collect();
    let mut line = clean.join("\t");
    while line.ends_with('\t') {
        line.pop();
    }
    line
}

/// "2026-12-12T04:59:09.9+00:00" → "2026-12-12".
fn day(stamp: &str) -> &str {
    stamp.get(..10).unwrap_or(stamp)
}

fn home() -> String {
    std::env::var("HOME").unwrap_or_default()
}

fn tilde(path: &str, home: &str) -> String {
    match path.strip_prefix(home) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
            format!("~{rest}")
        }
        _ => path.to_string(),
    }
}

fn untilde(path: &str, home: &str) -> String {
    match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{home}{rest}"),
        _ => path.to_string(),
    }
}

/// Commit the export when the folder is a git repository and it changed.
fn git_commit(dir: &Path, message: &str) -> Result<()> {
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .context("could not run git")
    };
    if !git(&["rev-parse", "--is-inside-work-tree"])?
        .status
        .success()
    {
        bail!(
            "{} is not a git repository: run `git init {}` once first",
            dir.display(),
            dir.display()
        );
    }
    git(&["add", FILE])?;
    if git(&["diff", "--cached", "--quiet"])?.status.success() {
        println!("Nothing changed since the last commit.");
        return Ok(());
    }
    let out = git(&["commit", "-q", "-m", message])?;
    if !out.status.success() {
        bail!(
            "git commit failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    println!("Committed: {message}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_paths_travel() {
        assert_eq!(tilde("/home/a/Music/x.mp3", "/home/a"), "~/Music/x.mp3");
        assert_eq!(tilde("/home/ab/x.mp3", "/home/a"), "/home/ab/x.mp3");
        assert_eq!(untilde("~/Music/x.mp3", "/home/b"), "/home/b/Music/x.mp3");
        assert_eq!(untilde("/mnt/x.mp3", "/home/b"), "/mnt/x.mp3");
    }

    /// Songs whose files are not there (gone ones, and owned ones outside
    /// any library) and album decisions that need no lookup come back as
    /// they were written.
    #[test]
    fn the_ledger_reads_back_the_same() {
        let base = std::env::temp_dir().join(format!("binyl-ledger-{}", uuid::Uuid::new_v4()));
        let conn = db::open(&base.join("a.db")).unwrap();
        conn.execute_batch(
            "INSERT INTO artists(id, name) VALUES (1, 'Perfect Clone');
             INSERT INTO releases(id, artist_id, title, year, folder)
                  VALUES (7, 1, 'Zona Militar', 2006, '/x/Zona Militar');
             INSERT INTO matches(release_id, score, status, matched_at)
                  VALUES (7, 0, 'none', 'now');
             INSERT INTO tracks(id, release_id, title, artist_credit, disc_no, track_no,
                                status, added_at, gone_at, gone_reason)
                  VALUES ('t1', 7, 'Not Tell', 'Perfect Clone', 1, 1, 'gone',
                          '2026-12-12T04:00:00Z', '2026-12-13T05:00:00Z', 'file missing on rescan'),
                         ('t2', 7, 'So What', NULL, 1, 2, 'owned', '2026-12-12T04:00:00Z', NULL, NULL),
                         ('t3', NULL, 'Tab' || char(9) || 'bed', NULL, NULL, NULL, 'gone',
                          '2026-12-10T00:00:00Z', '2026-12-11T00:00:00Z', 'deleted by hand');
             INSERT INTO files(track_id, path, format, size, mtime, scanned_at)
                  VALUES ('t1', '/x/Zona Militar/01.mp3', 'mp3', 1, 1, 'now'),
                         ('t2', '/x/Zona Militar/02.mp3', 'mp3', 1, 1, 'now'),
                         ('t3', '/y/loose.mp3', 'mp3', 1, 1, 'now');",
        )
        .unwrap();
        let first = render(&conn, &library_root(&conn).unwrap(), "/home/nobody").unwrap();
        assert!(first.contains("R\t/x/Zona Militar\n"), "{first}");
        assert!(first.contains("S\t2026-12-12\t02.mp3\n"), "{first}");
        assert!(
            first.contains("G\t2026-12-10\t2026-12-11\tdeleted by hand\t\t\t/y/loose.mp3\tTab bed"),
            "{first}"
        );

        run(&conn, &base.join("out"), false).unwrap();
        let mut copy = db::open(&base.join("b.db")).unwrap();
        import(&mut copy, &base.join("out"), None).unwrap();
        let again = render(&copy, &library_root(&copy).unwrap(), "/home/nobody").unwrap();
        assert_eq!(first, again);
        assert!(
            import(&mut copy, &base.join("out"), None).is_err(),
            "not into a full catalog"
        );
        std::fs::remove_dir_all(base).unwrap();
    }
}
