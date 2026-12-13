//! Album covers: which are missing, small, mixed or not square, and a
//! better one from the Cover Art Archive (or an image you name) put in every
//! song of the album.
//!
//! Sizes are measured from the songs the first time they are needed and kept
//! in the catalog; a scan forgets them for files that changed.

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, params};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use crate::covers::{Cover, Finder, dimensions, measure, sniff};
use crate::{config, ui};

/// What is wrong with an album's cover, worst first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Problem {
    None,
    Some,
    Small,
    Mixed,
    NotSquare,
}

impl Problem {
    fn title(self, min_px: i64) -> String {
        match self {
            Problem::None => "No cover".into(),
            Problem::Some => "Some songs without a cover".into(),
            Problem::Small => format!("Small, below {min_px} px"),
            Problem::Mixed => "Mixed, songs with different covers".into(),
            Problem::NotSquare => "Not square".into(),
        }
    }
}

/// A cover's width, height and bytes.
type Size = (i64, i64, i64);

struct Album {
    id: i64,
    name: String,
    /// (path, cover: width, height, bytes) of each song you have.
    songs: Vec<(String, Option<Size>)>,
    on_musicbrainz: bool,
}

impl Album {
    /// The cover most songs carry.
    fn main_cover(&self) -> Option<Size> {
        let mut counts: HashMap<Size, usize> = HashMap::new();
        for (_, c) in &self.songs {
            if let Some(c) = c {
                *counts.entry(*c).or_default() += 1;
            }
        }
        counts
            .into_iter()
            .max_by_key(|(c, n)| (*n, c.0))
            .map(|(c, _)| c)
    }

    fn problem(&self, min_px: i64) -> Option<Problem> {
        let with = self.songs.iter().filter(|(_, c)| c.is_some()).count();
        if with == 0 {
            return Some(Problem::None);
        }
        if with < self.songs.len() {
            return Some(Problem::Some);
        }
        let (w, h, _) = self.main_cover()?;
        if w.min(h) < min_px {
            return Some(Problem::Small);
        }
        // The same picture saved twice differs in bytes, not in size.
        let mut distinct: Vec<_> = self
            .songs
            .iter()
            .filter_map(|(_, c)| c.map(|(w, h, _)| (w, h)))
            .collect();
        distinct.sort();
        distinct.dedup();
        if distinct.len() > 1 {
            return Some(Problem::Mixed);
        }
        if (w - h).abs() * 20 > w.max(h) {
            return Some(Problem::NotSquare);
        }
        None
    }

    /// "1200×1200, 245 KB", or how the songs differ.
    fn describe(&self) -> String {
        // By size: the same picture saved twice is one line.
        let mut counts: HashMap<(i64, i64), (usize, i64)> = HashMap::new();
        let mut without = 0;
        for (_, c) in &self.songs {
            match c {
                Some((w, h, b)) => {
                    let e = counts.entry((*w, *h)).or_default();
                    e.0 += 1;
                    e.1 = e.1.max(*b);
                }
                None => without += 1,
            }
        }
        let mut parts: Vec<(Size, usize)> = counts
            .into_iter()
            .map(|((w, h), (n, b))| ((w, h, b), n))
            .collect();
        parts.sort_by_key(|(c, n)| (std::cmp::Reverse(*n), *c));
        let mut text: Vec<String> = parts
            .iter()
            .map(|(c, n)| {
                let size = format!("{}, {} KB", px(c.0, c.1), c.2 / 1024);
                if parts.len() > 1 || without > 0 {
                    format!("{n} song(s) {size}")
                } else {
                    size
                }
            })
            .collect();
        if without > 0 && !parts.is_empty() {
            text.push(format!("{without} without"));
        }
        text.join(", ")
    }
}

fn px(w: i64, h: i64) -> String {
    if w == 0 {
        "unknown size".into()
    } else {
        format!("{w}×{h}")
    }
}

pub fn run(
    conn: &Connection,
    query: &str,
    update: bool,
    all: bool,
    force: bool,
    from: Option<&str>,
) -> Result<()> {
    // Forcing over the whole library would replace every cover: say so.
    if force && query.trim().is_empty() && !all {
        bail!(
            "--force replaces covers that look fine: name the albums (binyl covers \"<album>\" --update --force), or add --all for every one"
        );
    }
    measure_missing(conn)?;
    let albums = albums(conn, query)?;
    let min_px = config::get().covers.min_px;
    if let Some(from) = from {
        return set_from(conn, &albums, query, from);
    }
    if update {
        return fix(conn, &albums, all || force, force, min_px);
    }

    let mut by_problem: Vec<(Problem, Vec<&Album>)> = Vec::new();
    let mut fine = 0;
    for album in &albums {
        match album.problem(min_px) {
            Some(p) => match by_problem.iter_mut().find(|(q, _)| *q == p) {
                Some((_, list)) => list.push(album),
                None => by_problem.push((p, vec![album])),
            },
            None => fine += 1,
        }
    }
    by_problem.sort_by_key(|(p, _)| *p);
    let width = albums
        .iter()
        .map(|a| a.name.chars().count())
        .max()
        .unwrap_or(0)
        .min(60);
    let mut bad = 0;
    for (problem, list) in &by_problem {
        bad += list.len();
        println!(
            "\n{}",
            ui::heading(format!("{} ({})", problem.title(min_px), list.len()))
        );
        let lines: Vec<String> = list
            .iter()
            .map(|a| {
                let note = if a.on_musicbrainz {
                    String::new()
                } else {
                    " (not on MusicBrainz)".into()
                };
                format!(
                    "{}  {}",
                    ui::fit(&a.name, width),
                    ui::dim(format!("{}{note}", a.describe()))
                )
            })
            .collect();
        ui::list(&lines);
    }
    println!();
    if bad == 0 {
        println!(
            "{}",
            ui::good(format!("Every cover is fine ({fine} album(s))."))
        );
        return Ok(());
    }
    println!("{} album(s) to fix, {fine} fine.", ui::warn(bad));
    ui::next(
        "binyl covers --update",
        "looks for better covers, asking before writing",
    );
    Ok(())
}

/// Measure the covers the catalog has no size for yet.
fn measure_missing(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT f.track_id, f.path FROM files f JOIN tracks t ON t.id = f.track_id
          WHERE t.status = 'owned' AND f.has_embedded_cover = 1 AND f.cover_width IS NULL",
    )?;
    let todo: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    if todo.is_empty() {
        return Ok(());
    }
    let bar = ui::progress(todo.len(), "measuring covers (once)");
    for (id, path) in &todo {
        bar.inc(1);
        match measure(Path::new(path)) {
            Some((w, h, bytes)) => conn.execute(
                "UPDATE files SET cover_width = ?2, cover_height = ?3, cover_bytes = ?4
                  WHERE track_id = ?1",
                params![id, w, h, bytes],
            )?,
            None if Path::new(path).exists() => conn.execute(
                "UPDATE files SET has_embedded_cover = 0 WHERE track_id = ?1",
                [id],
            )?,
            None => 0,
        };
    }
    bar.finish_and_clear();
    Ok(())
}

fn albums(conn: &Connection, query: &str) -> Result<Vec<Album>> {
    let mut stmt = conn.prepare(
        "SELECT r.id, COALESCE(r.artist_credit, a.name, ''), r.year, r.title,
                (r.mbid IS NOT NULL OR r.group_mbid IS NOT NULL),
                f.path, f.has_embedded_cover, f.cover_width, f.cover_height, f.cover_bytes
           FROM tracks t
           JOIN files f ON f.track_id = t.id
           JOIN releases r ON r.id = t.release_id
           LEFT JOIN artists a ON a.id = r.artist_id
          WHERE t.status = 'owned'
            AND (COALESCE(r.artist_credit, a.name, '') || ' ' || r.title || ' '
                 || COALESCE(r.folder, '')) LIKE '%' || ?1 || '%'
          ORDER BY LOWER(COALESCE(r.artist_credit, a.name, '')), r.year, LOWER(r.title), r.id,
                   f.path",
    )?;
    let mut out: Vec<Album> = Vec::new();
    let mut rows = stmt.query([query])?;
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        let cover = if r.get::<_, bool>(6)? {
            Some((
                r.get::<_, Option<i64>>(7)?.unwrap_or(0),
                r.get::<_, Option<i64>>(8)?.unwrap_or(0),
                r.get::<_, Option<i64>>(9)?.unwrap_or(0),
            ))
        } else {
            None
        };
        let song = (r.get(5)?, cover);
        match out.last_mut() {
            Some(a) if a.id == id => a.songs.push(song),
            _ => {
                let artist: String = r.get(1)?;
                let year: Option<i64> = r.get(2)?;
                let title: String = r.get(3)?;
                let name = match year {
                    Some(y) => format!("{artist} - {y} - {title}"),
                    None => format!("{artist} - {title}"),
                };
                out.push(Album {
                    id,
                    name,
                    songs: vec![song],
                    on_musicbrainz: r.get(4)?,
                });
            }
        }
    }
    Ok(out)
}

/// Better covers from the Cover Art Archive for the albums with a problem
/// (every album with `all`), only where the new one is bigger.
/// With `force`, the archive's cover goes in whatever its size, for covers
/// that are the wrong picture rather than a small one.
fn fix(conn: &Connection, albums: &[Album], all: bool, force: bool, min_px: i64) -> Result<()> {
    let chosen: Vec<&Album> = albums
        .iter()
        .filter(|a| all || a.problem(min_px).is_some())
        .collect();
    if chosen.is_empty() {
        println!("{}", ui::good("Every cover is fine: nothing to look for."));
        return Ok(());
    }
    let finder = Finder::new()?;
    let width = chosen
        .iter()
        .map(|a| a.name.chars().count())
        .max()
        .unwrap_or(0)
        .min(60);
    let mut plan: Vec<(&Album, Rc<Cover>, String)> = Vec::new();
    let mut not_found = Vec::new();
    let mut no_better = 0;
    let bar = ui::progress(chosen.len(), "looking for covers (Cover Art Archive)");
    for album in chosen {
        bar.inc(1);
        if !album.on_musicbrainz {
            not_found.push(format!("{} (not on MusicBrainz)", album.name));
            continue;
        }
        let Some(cover) = finder.online(conn, album.id)? else {
            not_found.push(album.name.clone());
            continue;
        };
        let Some((w, h)) = dimensions(&cover.data) else {
            not_found.push(format!(
                "{} (the archive's image is unreadable)",
                album.name
            ));
            continue;
        };
        let now = album.main_cover().map(|(w, h, _)| w.min(h)).unwrap_or(0);
        let incomplete = matches!(
            album.problem(min_px),
            Some(Problem::None | Problem::Some | Problem::Mixed)
        );
        let same = album.main_cover() == Some((w, h, cover.data.len() as i64))
            && album.problem(min_px).is_none();
        // Never a smaller cover; the same size only to complete or unify.
        // Forced: any size, unless it is already the archive's picture.
        let better = w.min(h) > now || (incomplete && w.min(h) >= now);
        if (force && !same) || better {
            let new = format!("{}, {} KB", px(w, h), cover.data.len() / 1024);
            let new = if w.min(h) < now {
                ui::warn(format!("{new} (smaller)"))
            } else {
                ui::good(new)
            };
            let line = format!(
                "{}  {} → {new}",
                ui::fit(&album.name, width),
                ui::dim(album.describe()),
            );
            plan.push((album, Rc::new(cover), line));
        } else {
            no_better += 1;
        }
    }
    bar.finish_and_clear();

    if !plan.is_empty() {
        let title = if force {
            "Covers to put in"
        } else {
            "Better covers found"
        };
        println!("{}", ui::heading(format!("{title} ({}):", plan.len())));
        let lines: Vec<&str> = plan.iter().map(|(_, _, l)| l.as_str()).collect();
        ui::list(&lines);
    }
    if !not_found.is_empty() {
        println!(
            "{}",
            ui::warn(format!("No cover found ({}):", not_found.len()))
        );
        ui::list(&not_found);
    }
    if no_better > 0 {
        if force {
            println!("{no_better} album(s) already have the archive's cover.");
        } else {
            println!("{no_better} album(s) already have a cover as big as the archive's.");
        }
    }
    if plan.is_empty() {
        if !not_found.is_empty() {
            ui::next(
                "binyl covers \"<album>\" --from <image file or URL>",
                "sets one you found yourself",
            );
        }
        return Ok(());
    }
    let songs: usize = plan.iter().map(|(a, _, _)| a.songs.len()).sum();
    if !ui::confirm(&format!(
        "Put the new cover in {songs} song(s) of {} album(s)?",
        plan.len()
    ))? {
        return Ok(());
    }
    write(
        conn,
        &plan
            .iter()
            .map(|(a, c, _)| (*a, c.clone()))
            .collect::<Vec<_>>(),
    )?;
    if !not_found.is_empty() {
        ui::next(
            "binyl covers \"<album>\" --from <image file or URL>",
            "sets the ones not found",
        );
    }
    Ok(())
}

/// The image a person names, for the one album `query` picks out.
fn set_from(conn: &Connection, albums: &[Album], query: &str, from: &str) -> Result<()> {
    let album = match albums {
        [one] => one,
        [] => bail!("no album matches \"{query}\""),
        many => {
            for a in many.iter().take(ui::shown()) {
                println!("  {}", a.name);
            }
            bail!(
                "\"{query}\" picks out {} albums: narrow it down",
                many.len()
            );
        }
    };
    let data = if from.starts_with("http://") || from.starts_with("https://") {
        let http = reqwest::blocking::Client::builder()
            .user_agent(crate::musicbrainz::user_agent())
            .timeout(std::time::Duration::from_secs(60))
            .build()?;
        let response = http.get(from).send()?.error_for_status()?;
        response.bytes()?.to_vec()
    } else {
        std::fs::read(from).with_context(|| format!("could not read {from}"))?
    };
    let Some((w, h)) = dimensions(&data) else {
        bail!("{from} is not an image binyl can read");
    };
    let cover = Cover {
        mime: sniff(&data),
        source: from.to_string(),
        data,
    };
    println!(
        "{}  {} → {}",
        album.name,
        ui::dim(album.describe()),
        ui::good(format!("{}, {} KB", px(w, h), cover.data.len() / 1024))
    );
    if w.min(h) < config::get().covers.min_px {
        println!(
            "{}",
            ui::warn(format!(
                "It is below {} px, small by your settings.",
                config::get().covers.min_px
            ))
        );
    }
    if !ui::confirm(&format!(
        "Put it in the {} song(s) of this album?",
        album.songs.len()
    ))? {
        return Ok(());
    }
    write(conn, &[(album, Rc::new(cover))])
}

fn write(conn: &Connection, plan: &[(&Album, Rc<Cover>)]) -> Result<()> {
    let songs: usize = plan.iter().map(|(a, _)| a.songs.len()).sum();
    let bar = ui::progress(songs, "writing covers");
    let (mut written, mut failed) = (0, Vec::new());
    for (album, cover) in plan {
        let (w, h) = dimensions(&cover.data).unwrap_or((0, 0));
        for (path, _) in &album.songs {
            bar.inc(1);
            match crate::commands::write::set_cover(Path::new(path), cover.clone()) {
                Ok(_) => {
                    written += 1;
                    let mtime = std::fs::metadata(path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs() as i64);
                    let size = std::fs::metadata(path).map(|m| m.len() as i64).ok();
                    // The catalog follows, so the next scan sees no change.
                    conn.execute(
                        "UPDATE files SET has_embedded_cover = 1, cover_width = ?2,
                                cover_height = ?3, cover_bytes = ?4,
                                size = COALESCE(?5, size), mtime = COALESCE(?6, mtime)
                          WHERE path = ?1",
                        params![path, w, h, cover.data.len() as i64, size, mtime],
                    )?;
                }
                Err(e) => failed.push(format!("{path} ({e:#})")),
            }
        }
    }
    bar.finish_and_clear();
    println!("{}", ui::good(format!("New cover in {written} song(s).")));
    if !failed.is_empty() {
        println!(
            "{}",
            ui::bad(format!("{} song(s) could not be written:", failed.len()))
        );
        ui::list(&failed);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn album(songs: &[Option<Size>]) -> Album {
        Album {
            id: 1,
            name: "A - 2000 - B".into(),
            songs: songs.iter().map(|c| ("x.mp3".to_string(), *c)).collect(),
            on_musicbrainz: true,
        }
    }

    #[test]
    fn problems_are_told_apart() {
        let big = Some((1200, 1200, 200_000));
        let resaved = Some((1200, 1200, 210_000));
        assert!(album(&[big, big]).problem(500).is_none());
        assert!(
            album(&[big, resaved]).problem(500).is_none(),
            "same picture saved twice"
        );
        assert!(album(&[None, None]).problem(500) == Some(Problem::None));
        assert!(album(&[big, None]).problem(500) == Some(Problem::Some));
        assert!(album(&[Some((300, 300, 1))]).problem(500) == Some(Problem::Small));
        assert!(album(&[big, big, Some((1000, 1000, 1))]).problem(500) == Some(Problem::Mixed));
        assert!(album(&[Some((1280, 900, 1))]).problem(500) == Some(Problem::NotSquare));
    }
}
