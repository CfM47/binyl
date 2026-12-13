//! Find the front cover of an album, to embed in the songs that lack one.
//!
//! In order: the picture another song of the album already carries (what a
//! player shows for it today), the Cover Art Archive's front for the
//! identified edition or its release group, and an image in the album's
//! folder that is named like a front cover.

use anyhow::Result;
use lofty::config::{ParseOptions, ParsingMode};
use lofty::file::TaggedFileExt;
use lofty::picture::{MimeType, PictureType};
use lofty::probe::Probe;
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub struct Cover {
    pub data: Vec<u8>,
    pub mime: MimeType,
    /// Where it came from, for the report.
    pub source: String,
}

impl std::fmt::Debug for Cover {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cover({} bytes from {})", self.data.len(), self.source)
    }
}

/// Smaller than this is a thumbnail ("AlbumArtSmall.jpg"), not a cover.
const MIN_BYTES: usize = 8 * 1024;

pub struct Finder {
    http: reqwest::blocking::Client,
    cache: Option<PathBuf>,
}

impl Finder {
    pub fn new() -> Result<Self> {
        let http = reqwest::blocking::Client::builder()
            .user_agent(crate::musicbrainz::user_agent())
            .timeout(Duration::from_secs(30))
            .build()?;
        let cache = directories::ProjectDirs::from("", "", "binyl")
            .map(|d| d.cache_dir().join("covers"))
            .filter(|d| std::fs::create_dir_all(d).is_ok());
        Ok(Self { http, cache })
    }

    pub fn find(&self, conn: &Connection, release_id: i64) -> Result<Option<Cover>> {
        if let Some(cover) = from_siblings(conn, release_id)? {
            return Ok(Some(cover));
        }
        if let Some(cover) = self.online(conn, release_id)? {
            return Ok(Some(cover));
        }
        from_folder(conn, release_id)
    }

    /// The Cover Art Archive's front for the identified edition, else for
    /// its album (release group).
    pub fn online(&self, conn: &Connection, release_id: i64) -> Result<Option<Cover>> {
        let (mbid, group): (Option<String>, Option<String>) = conn.query_row(
            "SELECT mbid, group_mbid FROM releases WHERE id = ?1",
            [release_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        for (kind, id) in [("release", mbid), ("release-group", group)] {
            if let Some(id) = id
                && let Some(cover) = self.archive(kind, &id)
            {
                return Ok(Some(cover));
            }
        }
        Ok(None)
    }

    /// The Cover Art Archive's front, at the configured size (`covers.size`). Answers,
    /// "none" included, are kept on disk so a second run asks nothing.
    fn archive(&self, kind: &str, id: &str) -> Option<Cover> {
        let size = crate::config::get().covers.size.as_str();
        // 1200 px keeps the cache name of earlier versions.
        let key = match size {
            "1200" => format!("{kind}-{id}"),
            other => format!("{kind}-{id}-{other}"),
        };
        let cached = self.cache.as_ref().map(|d| d.join(key));
        let source = format!("Cover Art Archive ({kind})");
        if let Some(path) = &cached
            && let Ok(data) = std::fs::read(path)
        {
            return (!data.is_empty()).then(|| Cover {
                mime: sniff(&data),
                data,
                source,
            });
        }
        let url = match size {
            "original" => format!("https://coverartarchive.org/{kind}/{id}/front"),
            px => format!("https://coverartarchive.org/{kind}/{id}/front-{px}"),
        };
        let response = self.http.get(&url).send().ok()?;
        let data = if response.status().is_success() {
            response.bytes().ok()?.to_vec()
        } else if response.status() == reqwest::StatusCode::NOT_FOUND {
            Vec::new()
        } else {
            // A hiccup, not an answer: try again next run.
            return None;
        };
        if let Some(path) = &cached {
            let _ = std::fs::write(path, &data);
        }
        (!data.is_empty()).then(|| Cover {
            mime: sniff(&data),
            data,
            source,
        })
    }
}

fn from_siblings(conn: &Connection, release_id: i64) -> Result<Option<Cover>> {
    let mut stmt = conn.prepare(
        "SELECT f.path FROM tracks t JOIN files f ON f.track_id = t.id
          WHERE t.release_id = ?1 AND t.status = 'owned' AND f.has_embedded_cover = 1
          ORDER BY f.path",
    )?;
    let paths: Vec<String> = stmt
        .query_map([release_id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for path in paths {
        let Ok(file) = Probe::open(&path).and_then(|p| {
            p.options(ParseOptions::new().parsing_mode(ParsingMode::Relaxed))
                .read()
        }) else {
            continue;
        };
        let Some(tag) = file.primary_tag() else {
            continue;
        };
        let pictures = tag.pictures();
        let best = pictures
            .iter()
            .find(|p| p.pic_type() == PictureType::CoverFront)
            .or(pictures.first());
        if let Some(p) = best.filter(|p| p.data().len() >= MIN_BYTES) {
            let name = Path::new(&path)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            return Ok(Some(Cover {
                data: p.data().to_vec(),
                mime: p.mime_type().cloned().unwrap_or_else(|| sniff(p.data())),
                source: format!("song {name}"),
            }));
        }
    }
    Ok(None)
}

fn from_folder(conn: &Connection, release_id: i64) -> Result<Option<Cover>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT rtrim(rtrim(f.path, replace(f.path, '/', '')), '/')
           FROM tracks t JOIN files f ON f.track_id = t.id
          WHERE t.release_id = ?1 AND t.status = 'owned'",
    )?;
    let dirs: Vec<String> = stmt
        .query_map([release_id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut images = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            if is_image(&path) && size >= MIN_BYTES as u64 {
                images.push((path, size));
            }
        }
    }
    let Some(path) = pick(&images) else {
        return Ok(None);
    };
    let data = std::fs::read(&path)?;
    Ok(Some(Cover {
        mime: sniff(&data),
        data,
        source: format!(
            "image {}",
            path.file_name().unwrap_or_default().to_string_lossy()
        ),
    }))
}

/// Width and height of an image, from its header.
pub fn dimensions(data: &[u8]) -> Option<(i64, i64)> {
    imagesize::blob_size(data)
        .ok()
        .map(|s| (s.width as i64, s.height as i64))
}

/// The front cover a song carries (or its only picture): width, height and
/// bytes; width and height 0 when the image cannot be measured. `None` when
/// the song has no picture or cannot be read.
pub fn measure(path: &Path) -> Option<(i64, i64, i64)> {
    let file = Probe::open(path)
        .and_then(|p| {
            p.options(ParseOptions::new().parsing_mode(ParsingMode::Relaxed))
                .read()
        })
        .ok()?;
    let tag = file.primary_tag()?;
    let pictures = tag.pictures();
    let front = pictures
        .iter()
        .find(|p| p.pic_type() == PictureType::CoverFront)
        .or(pictures.first())?;
    let (w, h) = dimensions(front.data()).unwrap_or((0, 0));
    Some((w, h, front.data().len() as i64))
}

pub fn is_image(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "jpg" | "jpeg" | "png" | "gif" | "bmp"
        )
    })
}

/// A front cover by its name ("folder.jpg", "Cover.jpg", "Album - Front.jpg"),
/// else the biggest image that is not plainly something else (back, disc,
/// inlay). Ties go to the biggest file.
fn pick(images: &[(PathBuf, u64)]) -> Option<PathBuf> {
    const FRONT: &[&str] = &[
        "front",
        "cover",
        "folder",
        "portada",
        "caratula",
        "carátula",
    ];
    const OTHER: &[&str] = &[
        "back", "cd", "disc", "disk", "inlay", "inside", "interior", "tray", "booklet", "contra",
        "trasera", "small", "thumb",
    ];
    let words = |p: &Path| {
        p.file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    let rank = |p: &Path| {
        let w = words(p);
        let other = w.iter().any(|w| OTHER.contains(&w.as_str()));
        let front = w.iter().any(|w| FRONT.contains(&w.as_str()));
        match (front, other) {
            (true, false) => 2,
            (false, false) => 1,
            _ => 0,
        }
    };
    images
        .iter()
        .filter(|(p, _)| rank(p) > 0)
        .max_by_key(|(p, size)| (rank(p), *size))
        .map(|(p, _)| p.clone())
}

pub fn sniff(data: &[u8]) -> MimeType {
    match data {
        [0x89, b'P', b'N', b'G', ..] => MimeType::Png,
        [b'G', b'I', b'F', ..] => MimeType::Gif,
        [b'B', b'M', ..] => MimeType::Bmp,
        _ => MimeType::Jpeg,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[(&str, u64)]) -> Option<String> {
        let images: Vec<_> = list.iter().map(|(n, s)| (PathBuf::from(n), *s)).collect();
        pick(&images).map(|p| p.display().to_string())
    }

    #[test]
    fn front_cover_wins_over_bigger_scans() {
        assert_eq!(
            names(&[
                ("a/Back.jpg", 900),
                ("a/Folder.jpg", 100),
                ("a/booklet 3.jpg", 990)
            ]),
            Some("a/Folder.jpg".into())
        );
        assert_eq!(
            names(&[("a/cd.jpg", 900), ("a/scan.jpg", 100), ("a/scan2.jpg", 300)]),
            Some("a/scan2.jpg".into())
        );
        assert_eq!(names(&[("a/Back.jpg", 900), ("a/CD Front.jpg", 9)]), None);
    }
}
