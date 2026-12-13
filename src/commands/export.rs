//! The catalog as plain text for git: one song per line, one album per
//! line, always in the same order, so a commit's diff reads as "these songs
//! came, these went, this album was identified". The SQLite file itself is
//! a poor fit for git (binary, and mostly MusicBrainz cache).

use anyhow::{Context, Result, bail};
use rusqlite::Connection;
use serde::Serialize;
use std::io::Write;
use std::path::Path;

#[derive(Serialize)]
struct Song {
    artist: Option<String>,
    album: Option<String>,
    year: Option<i64>,
    disc: Option<i64>,
    track: Option<i64>,
    title: Option<String>,
    length: Option<String>,
    status: String,
    added: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    gone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    gone_reason: Option<String>,
    format: Option<String>,
    kbps: Option<i64>,
    path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recording_mbid: Option<String>,
    id: String,
}

#[derive(Serialize)]
struct Album {
    artist: Option<String>,
    title: String,
    year: Option<i64>,
    #[serde(rename = "type")]
    kind: Option<String>,
    label: Option<String>,
    songs_owned: i64,
    songs_gone: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    release_mbid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    release_group_mbid: Option<String>,
    /// What came of looking it up: auto, accepted, rejected, pending, none.
    #[serde(skip_serializing_if = "Option::is_none")]
    match_status: Option<String>,
}

pub fn run(conn: &Connection, dir: &Path, commit: bool) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("could not create {}", dir.display()))?;
    let home = std::env::var("HOME").unwrap_or_default();
    let tilde = |p: String| {
        if !home.is_empty() && p.starts_with(&home) {
            format!("~{}", &p[home.len()..])
        } else {
            p
        }
    };

    let mut stmt = conn.prepare(
        "SELECT COALESCE(t.artist_credit, r.artist_credit, a.name), r.title, r.year, t.disc_no, t.track_no,
                t.title, t.duration_ms, t.status, t.added_at, t.gone_at, t.gone_reason,
                f.format, f.bitrate_kbps, f.path, t.mbid, t.id
           FROM tracks t
           LEFT JOIN files f ON f.track_id = t.id
           LEFT JOIN releases r ON r.id = t.release_id
           LEFT JOIN artists a ON a.id = r.artist_id
          ORDER BY LOWER(COALESCE(r.artist_credit, a.name, '')), r.year, LOWER(r.title),
                   r.id, t.disc_no, t.track_no, LOWER(t.title), t.id",
    )?;
    let songs: Vec<Song> = stmt
        .query_map([], |r| {
            let ms: Option<i64> = r.get(6)?;
            Ok(Song {
                artist: r.get(0)?,
                album: r.get(1)?,
                year: r.get(2)?,
                disc: r.get(3)?,
                track: r.get(4)?,
                title: r.get(5)?,
                length: ms.map(crate::ui::duration),
                status: r.get(7)?,
                added: r.get(8)?,
                gone: r.get(9)?,
                gone_reason: r.get(10)?,
                format: r.get(11)?,
                kbps: r.get(12)?,
                path: r.get::<_, Option<String>>(13)?.map(&tilde),
                recording_mbid: r.get(14)?,
                id: r.get(15)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;

    let mut stmt = conn.prepare(
        "SELECT COALESCE(r.artist_credit, a.name), r.title, r.year, r.release_type, r.label,
                (SELECT COUNT(*) FROM tracks t WHERE t.release_id = r.id AND t.status = 'owned'),
                (SELECT COUNT(*) FROM tracks t WHERE t.release_id = r.id AND t.status = 'gone'),
                r.mbid, r.group_mbid, m.status
           FROM releases r
           LEFT JOIN artists a ON a.id = r.artist_id
           LEFT JOIN matches m ON m.release_id = r.id
          WHERE EXISTS (SELECT 1 FROM tracks t WHERE t.release_id = r.id)
          ORDER BY LOWER(COALESCE(r.artist_credit, a.name, '')), r.year, LOWER(r.title), r.id",
    )?;
    let albums: Vec<Album> = stmt
        .query_map([], |r| {
            Ok(Album {
                artist: r.get(0)?,
                title: r.get(1)?,
                year: r.get(2)?,
                kind: r.get(3)?,
                label: r.get(4)?,
                songs_owned: r.get(5)?,
                songs_gone: r.get(6)?,
                release_mbid: r.get(7)?,
                release_group_mbid: r.get(8)?,
                match_status: r.get(9)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;

    write_lines(&dir.join("songs.jsonl"), &songs)?;
    write_lines(&dir.join("albums.jsonl"), &albums)?;
    let owned = songs.iter().filter(|s| s.status == "owned").count();
    println!(
        "{} song(s) ({owned} owned, {} gone) and {} album(s) written to {}.",
        songs.len(),
        songs.len() - owned,
        albums.len(),
        dir.display()
    );
    if commit {
        git_commit(dir, owned, songs.len() - owned)?;
    }
    Ok(())
}

/// One JSON object per line, written whole or not at all.
fn write_lines<T: Serialize>(path: &Path, rows: &[T]) -> Result<()> {
    let part = path.with_extension("jsonl.part");
    let mut out = std::io::BufWriter::new(std::fs::File::create(&part)?);
    for row in rows {
        serde_json::to_writer(&mut out, row)?;
        out.write_all(b"\n")?;
    }
    out.flush()?;
    drop(out);
    std::fs::rename(&part, path)?;
    Ok(())
}

/// Commit the export when the folder is a git repository and it changed.
fn git_commit(dir: &Path, owned: usize, gone: usize) -> Result<()> {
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
    git(&["add", "songs.jsonl", "albums.jsonl"])?;
    if git(&["diff", "--cached", "--quiet"])?.status.success() {
        println!("Nothing changed since the last commit.");
        return Ok(());
    }
    let stat = git(&["diff", "--cached", "--numstat", "songs.jsonl"])?;
    let summary = String::from_utf8_lossy(&stat.stdout);
    let numbers: Vec<usize> = summary
        .split_whitespace()
        .take(2)
        .map(|n| n.parse().unwrap_or(0))
        .collect();
    let (added, removed) = (
        numbers.first().copied().unwrap_or(0),
        numbers.get(1).copied().unwrap_or(0),
    );
    let message = format!("{owned} owned, {gone} gone ({added} line(s) in, {removed} out)");
    let out = git(&["commit", "-q", "-m", &message])?;
    if !out.status.success() {
        bail!(
            "git commit failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    println!("Committed: {message}");
    Ok(())
}
