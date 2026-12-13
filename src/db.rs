use anyhow::{Context, Result};
use rusqlite::Connection;
use std::path::{Path, PathBuf};

/// Artist > release > track, with the file that currently backs each track.
///
/// A track row is never deleted: when its file disappears it turns `gone`, so
/// the catalog doubles as a ledger of every song ever owned.
const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS artists (
    id         INTEGER PRIMARY KEY,
    name       TEXT NOT NULL UNIQUE COLLATE NOCASE,
    sort_name  TEXT,
    mbid       TEXT
);

CREATE TABLE IF NOT EXISTS releases (
    id          INTEGER PRIMARY KEY,
    artist_id   INTEGER REFERENCES artists(id),
    title       TEXT NOT NULL COLLATE NOCASE,
    year        INTEGER,
    genre       TEXT,
    track_total INTEGER,
    disc_total  INTEGER,
    mbid        TEXT,
    folder      TEXT
);
CREATE INDEX IF NOT EXISTS releases_artist ON releases(artist_id);

CREATE TABLE IF NOT EXISTS tracks (
    id            TEXT PRIMARY KEY,
    release_id    INTEGER REFERENCES releases(id),
    title         TEXT,
    artist_credit TEXT,
    disc_no       INTEGER,
    track_no      INTEGER,
    duration_ms   INTEGER,
    genre         TEXT,
    year          INTEGER,
    mbid          TEXT,
    status        TEXT NOT NULL DEFAULT 'owned' CHECK(status IN ('owned','gone')),
    added_at      TEXT NOT NULL,
    gone_at       TEXT,
    gone_reason   TEXT
);
CREATE INDEX IF NOT EXISTS tracks_release ON tracks(release_id);

CREATE TABLE IF NOT EXISTS track_artists (
    track_id  TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    artist_id INTEGER NOT NULL REFERENCES artists(id),
    role      TEXT NOT NULL CHECK(role IN ('main','featured')),
    position  INTEGER NOT NULL,
    PRIMARY KEY (track_id, artist_id, role)
);

CREATE TABLE IF NOT EXISTS files (
    id                 INTEGER PRIMARY KEY,
    track_id           TEXT NOT NULL UNIQUE REFERENCES tracks(id) ON DELETE CASCADE,
    path               TEXT NOT NULL UNIQUE,
    format             TEXT NOT NULL,
    size               INTEGER NOT NULL,
    mtime              INTEGER NOT NULL,
    bitrate_kbps       INTEGER,
    sample_rate        INTEGER,
    channels           INTEGER,
    has_embedded_cover INTEGER NOT NULL DEFAULT 0,
    tags_json          TEXT,
    scanned_at         TEXT NOT NULL
);

-- Copies of the library on other disks, kept by `binyl sync`. The id is
-- also written on the copy itself, so a disk is known wherever it mounts.
CREATE TABLE IF NOT EXISTS mirrors (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    path       TEXT NOT NULL,
    source     TEXT NOT NULL,
    synced_at  TEXT NOT NULL,
    files      INTEGER NOT NULL,
    bytes      INTEGER NOT NULL
);

-- The best MusicBrainz release found for a local release, and what became
-- of it. 'auto' was good enough to take unasked; 'pending' waits for review.
CREATE TABLE IF NOT EXISTS matches (
    release_id  INTEGER PRIMARY KEY REFERENCES releases(id) ON DELETE CASCADE,
    mbid        TEXT,
    score       REAL NOT NULL,
    status      TEXT NOT NULL
                CHECK(status IN ('auto','pending','accepted','rejected','none')),
    pairs_json  TEXT NOT NULL DEFAULT '[]',
    candidates  TEXT NOT NULL DEFAULT '[]',
    matched_at  TEXT NOT NULL
);
"#;

/// Where the catalog lives: `$BINYL_DB` if set, else the platform data dir.
pub fn default_path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("BINYL_DB") {
        return Ok(PathBuf::from(path));
    }
    let dirs = directories::ProjectDirs::from("", "", "binyl")
        .context("could not work out a data directory")?;
    Ok(dirs.data_dir().join("catalog.db"))
}

pub fn open(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(path)
        .with_context(|| format!("could not open catalog at {}", path.display()))?;
    // Matching workers and a review session may share the file.
    conn.busy_timeout(std::time::Duration::from_secs(30))?;
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;")?;
    conn.execute_batch(SCHEMA)?;
    migrate(&conn)?;
    Ok(conn)
}

/// Columns added after a table first shipped. SQLite has no
/// `ADD COLUMN IF NOT EXISTS`, so a duplicate-column error means done.
const MIGRATIONS: &[&str] = &[
    "ALTER TABLE matches ADD COLUMN release_json TEXT",
    "ALTER TABLE matches ADD COLUMN applied_at TEXT",
    "ALTER TABLE releases ADD COLUMN artist_credit TEXT",
    "ALTER TABLE releases ADD COLUMN release_type TEXT",
    "ALTER TABLE releases ADD COLUMN label TEXT",
    "ALTER TABLE releases ADD COLUMN group_mbid TEXT",
    "ALTER TABLE releases ADD COLUMN edition_date TEXT",
    "ALTER TABLE tracks ADD COLUMN track_total INTEGER",
    // The front cover's size, measured by `binyl covers` when first needed.
    "ALTER TABLE files ADD COLUMN cover_width INTEGER",
    "ALTER TABLE files ADD COLUMN cover_height INTEGER",
    "ALTER TABLE files ADD COLUMN cover_bytes INTEGER",
];

fn migrate(conn: &Connection) -> Result<()> {
    for sql in MIGRATIONS {
        if let Err(e) = conn.execute(sql, [])
            && !e.to_string().contains("duplicate column")
        {
            return Err(e.into());
        }
    }
    Ok(())
}

pub fn artist_id(conn: &Connection, name: &str) -> Result<i64> {
    conn.execute(
        "INSERT INTO artists(name) VALUES (?1) ON CONFLICT(name) DO NOTHING",
        [name],
    )?;
    Ok(
        conn.query_row("SELECT id FROM artists WHERE name = ?1", [name], |r| {
            r.get(0)
        })?,
    )
}

/// Find or create a release. Releases are keyed by (album artist, title);
/// the remaining fields fill in whatever the first track that knows them says.
pub fn release_id(
    conn: &Connection,
    artist_id: Option<i64>,
    title: &str,
    fields: &ReleaseFields,
) -> Result<i64> {
    use rusqlite::OptionalExtension;
    let existing: Option<i64> = conn
        .query_row(
            // Two albums can share artist and title (a band's self-titled
            // records): the release id in the tags tells them apart.
            "SELECT id FROM releases WHERE artist_id IS ?1 AND title = ?2
                AND (?3 IS NULL OR mbid IS NULL OR mbid = ?3)
              ORDER BY mbid IS ?3 DESC, id LIMIT 1",
            rusqlite::params![artist_id, title, fields.mbid],
            |r| r.get(0),
        )
        .optional()?;
    let id = match existing {
        Some(id) => id,
        None => {
            conn.execute(
                "INSERT INTO releases(artist_id, title) VALUES (?1, ?2)",
                rusqlite::params![artist_id, title],
            )?;
            conn.last_insert_rowid()
        }
    };
    conn.execute(
        "UPDATE releases SET
            year        = COALESCE(year, ?2),
            genre       = COALESCE(genre, ?3),
            track_total = COALESCE(track_total, ?4),
            disc_total  = COALESCE(disc_total, ?5),
            mbid        = COALESCE(mbid, ?6),
            folder      = COALESCE(folder, ?7)
         WHERE id = ?1",
        rusqlite::params![
            id,
            fields.year,
            fields.genre,
            fields.track_total,
            fields.disc_total,
            fields.mbid,
            fields.folder
        ],
    )?;
    Ok(id)
}

#[derive(Default)]
pub struct ReleaseFields {
    pub year: Option<i64>,
    pub genre: Option<String>,
    pub track_total: Option<i64>,
    pub disc_total: Option<i64>,
    pub mbid: Option<String>,
    pub folder: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_applies_twice() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn.execute_batch(SCHEMA).unwrap();
    }

    #[test]
    fn artists_are_case_insensitive() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        assert_eq!(
            artist_id(&conn, "Slayer").unwrap(),
            artist_id(&conn, "SLAYER").unwrap()
        );
    }

    #[test]
    fn release_keeps_first_known_fields() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        let a = artist_id(&conn, "Metallica").unwrap();
        let first = ReleaseFields {
            year: Some(1986),
            ..Default::default()
        };
        let later = ReleaseFields {
            year: Some(2017),
            genre: Some("Thrash".into()),
            ..Default::default()
        };
        let r1 = release_id(&conn, Some(a), "Master of Puppets", &first).unwrap();
        let r2 = release_id(&conn, Some(a), "master of puppets", &later).unwrap();
        assert_eq!(r1, r2);
        let (year, genre): (i64, String) = conn
            .query_row(
                "SELECT year, genre FROM releases WHERE id = ?1",
                [r1],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((year, genre.as_str()), (1986, "Thrash"));
    }
}
