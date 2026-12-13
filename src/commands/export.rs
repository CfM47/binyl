//! The catalog as one SQL text file for git, `catalog.sql`, from which
//! `binyl import` rebuilds the same catalog. Every row of every table is
//! there, one INSERT per line, in primary-key order, so git stores each
//! commit as the few lines that changed. Only the MusicBrainz cache is left
//! out: it fills again on demand. Paths under the home folder are written
//! with `~`, so a new computer or user name reads them as its own.

use anyhow::{Context, Result, bail};
use rusqlite::Connection;
use rusqlite::types::Value;
use std::fmt::Write as _;
use std::io::{BufRead, Write};
use std::path::Path;

const FILE: &str = "catalog.sql";
/// First line of the file; bumped when its shape changes.
const HEADER: &str = "-- binyl catalog, format 1";

/// Tables in the order they can be filled, and how to sort their rows.
const TABLES: &[(&str, &str)] = &[
    ("artists", "id"),
    ("releases", "id"),
    ("matches", "release_id"),
    ("tracks", "id"),
    ("files", "id"),
    ("track_artists", "track_id, artist_id, role"),
    ("mirrors", "id"),
];

/// Columns holding paths, written with `~` for the home folder.
const PATHS: &[(&str, &str)] = &[
    ("files", "path"),
    ("releases", "folder"),
    ("mirrors", "path"),
    ("mirrors", "source"),
];

pub fn run(conn: &Connection, dir: &Path, commit: bool) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("could not create {}", dir.display()))?;
    let home = std::env::var("HOME").unwrap_or_default();
    let path = dir.join(FILE);
    let part = dir.join(format!("{FILE}.part"));
    let mut out = std::io::BufWriter::new(std::fs::File::create(&part)?);
    writeln!(out, "{HEADER}")?;
    for (table, order) in TABLES {
        dump(conn, table, order, &home, &mut out)?;
    }
    out.flush()?;
    drop(out);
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
        crate::commands::sync::human(std::fs::metadata(&path)?.len())
    );
    if commit {
        git_commit(dir, &format!("{owned} owned, {gone} gone"))?;
    }
    Ok(())
}

/// One INSERT per row, columns named, so the file reads back whatever order
/// a catalog's columns ended up in.
fn dump(
    conn: &Connection,
    table: &str,
    order: &str,
    home: &str,
    out: &mut impl Write,
) -> Result<()> {
    let mut stmt = conn.prepare(&format!("SELECT * FROM {table} ORDER BY {order}"))?;
    let names: Vec<String> = stmt.column_names().map(str::to_string).collect();
    let prefix = format!("INSERT INTO {table}({}) VALUES(", names.join(","));
    let mut rows = stmt.query([])?;
    let mut line = String::new();
    while let Some(row) = rows.next()? {
        line.clear();
        line.push_str(&prefix);
        for (i, name) in names.iter().enumerate() {
            if i > 0 {
                line.push(',');
            }
            let mut value = row.get::<_, Value>(i)?;
            if let Value::Text(t) = &value
                && PATHS.contains(&(table, name.as_str()))
                && !home.is_empty()
                && let Some(rest) = t.strip_prefix(home)
                && (rest.is_empty() || rest.starts_with('/'))
            {
                value = Value::Text(format!("~{rest}"));
            }
            literal(&value, &mut line)?;
        }
        line.push_str(");\n");
        out.write_all(line.as_bytes())?;
    }
    Ok(())
}

/// A value as SQL, on one line: line breaks inside text become char(10).
fn literal(value: &Value, out: &mut String) -> Result<()> {
    match value {
        Value::Null => out.push_str("NULL"),
        Value::Integer(n) => write!(out, "{n}")?,
        Value::Real(x) if x.is_finite() => write!(out, "{x:?}")?,
        Value::Real(_) => out.push_str("NULL"),
        Value::Text(t) => {
            out.push('\'');
            for c in t.chars() {
                match c {
                    '\'' => out.push_str("''"),
                    '\n' => out.push_str("'||char(10)||'"),
                    '\r' => out.push_str("'||char(13)||'"),
                    c => out.push(c),
                }
            }
            out.push('\'');
        }
        Value::Blob(b) => {
            out.push_str("X'");
            for byte in b {
                write!(out, "{byte:02X}")?;
            }
            out.push('\'');
        }
    }
    Ok(())
}

/// Rebuild the catalog from an export, into an empty catalog.
pub fn import(conn: &mut Connection, dir: &Path) -> Result<()> {
    let path = if dir.is_dir() {
        dir.join(FILE)
    } else {
        dir.to_path_buf()
    };
    let file = std::fs::File::open(&path)
        .with_context(|| format!("no {}: is it a binyl export?", path.display()))?;
    let mut lines = std::io::BufReader::new(file).lines();
    let first = lines.next().transpose()?.unwrap_or_default();
    if first != HEADER {
        bail!(
            "{} is not a binyl export binyl can read (\"{first}\")",
            path.display()
        );
    }
    let existing: i64 = conn.query_row(
        "SELECT (SELECT COUNT(*) FROM tracks) + (SELECT COUNT(*) FROM releases)
              + (SELECT COUNT(*) FROM artists)",
        [],
        |r| r.get(0),
    )?;
    if existing > 0 {
        bail!("the catalog is not empty: point BINYL_DB at a new file, or move the old one away");
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let tx = conn.transaction()?;
    tx.execute_batch("PRAGMA defer_foreign_keys = ON;")?;
    for (n, line) in lines.enumerate() {
        let line = line?;
        if line.trim().is_empty() || line.starts_with("--") {
            continue;
        }
        tx.execute_batch(&line)
            .with_context(|| format!("{} line {}", path.display(), n + 2))?;
    }
    for (table, column) in PATHS {
        tx.execute(
            &format!(
                "UPDATE {table} SET {column} = ?1 || substr({column}, 2)
                  WHERE {column} = '~' OR {column} LIKE '~/%'"
            ),
            [&home],
        )?;
    }
    tx.commit()?;
    let (songs, albums): (i64, i64) = conn.query_row(
        "SELECT (SELECT COUNT(*) FROM tracks), (SELECT COUNT(*) FROM releases)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    println!(
        "{songs} song(s) and {albums} album(s) imported. Run `binyl scan` on the library to check the files."
    );
    Ok(())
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
    fn text_stays_on_one_line_and_reads_back() {
        let mut s = String::new();
        literal(&Value::Text("it's\na".into()), &mut s).unwrap();
        assert_eq!(s, "'it''s'||char(10)||'a'");
        let conn = Connection::open_in_memory().unwrap();
        let back: String = conn
            .query_row(&format!("SELECT {s}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(back, "it's\na");
    }

    #[test]
    fn export_and_import_give_back_the_same_catalog() {
        let base = std::env::temp_dir().join(format!("binyl-export-{}", uuid::Uuid::new_v4()));
        let conn = crate::db::open(&base.join("a.db")).unwrap();
        let home = std::env::var("HOME").unwrap_or_default();
        conn.execute_batch(&format!(
            "INSERT INTO artists(id, name, mbid) VALUES (1, 'Metallica', 'm1');
             INSERT INTO releases(id, artist_id, title, year, folder)
                  VALUES (7, 1, 'Load', 1996, '{home}/Music/Load');
             INSERT INTO matches(release_id, mbid, score, status, matched_at, release_json)
                  VALUES (7, 'r1', 0.97, 'auto', 'now', '{{\"a\": \"b''c\"}}');
             INSERT INTO tracks(id, release_id, title, status, added_at, gone_at)
                  VALUES ('t1', 7, 'Until It Sleeps', 'gone', 'then', 'now');
             INSERT INTO track_artists VALUES ('t1', 1, 'main', 0);
             INSERT INTO files(track_id, path, format, size, mtime, scanned_at, tags_json)
                  VALUES ('t1', '{home}/Music/Load/04.mp3', 'mp3', 10, 5, 'now', 'x' || char(10) || 'y');"
        ))
        .unwrap();
        run(&conn, &base.join("out"), false).unwrap();
        let mut copy = crate::db::open(&base.join("b.db")).unwrap();
        import(&mut copy, &base.join("out")).unwrap();
        run(&copy, &base.join("again"), false).unwrap();
        assert_eq!(
            std::fs::read_to_string(base.join("out").join(FILE)).unwrap(),
            std::fs::read_to_string(base.join("again").join(FILE)).unwrap(),
        );
        let path: String = copy
            .query_row("SELECT path FROM files", [], |r| r.get(0))
            .unwrap();
        assert_eq!(path, format!("{home}/Music/Load/04.mp3"));
        assert!(
            import(&mut copy, &base.join("out")).is_err(),
            "not into a full catalog"
        );
        std::fs::remove_dir_all(base).unwrap();
    }
}
