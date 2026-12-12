//! A small MusicBrainz client: release search and release lookup.
//!
//! MusicBrainz allows one request per second from an anonymous client. Every
//! response is cached in the catalog, so re-scoring after a tweak to the
//! matcher costs no requests at all.
// Some fields are read only once matches are applied to the catalog.
#![allow(dead_code)]

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use std::time::{Duration, Instant};

const BASE: &str = "https://musicbrainz.org/ws/2";
const USER_AGENT: &str = concat!("binyl/", env!("CARGO_PKG_VERSION"));
const MIN_GAP: Duration = Duration::from_millis(1100);

pub struct Client<'a> {
    http: reqwest::blocking::Client,
    conn: &'a Connection,
    last: Option<Instant>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ArtistCredit {
    pub name: String,
    #[serde(default)]
    pub joinphrase: String,
    pub artist: Artist,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Artist {
    pub id: String,
    pub name: String,
    #[serde(rename = "sort-name", default)]
    pub sort_name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReleaseGroup {
    pub id: String,
    #[serde(rename = "primary-type")]
    pub primary_type: Option<String>,
    #[serde(rename = "secondary-types", default)]
    pub secondary_types: Vec<String>,
    #[serde(rename = "first-release-date")]
    pub first_release_date: Option<String>,
    /// Only on search results.
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub score: Option<i64>,
    #[serde(rename = "artist-credit", default)]
    pub artist_credit: Vec<ArtistCredit>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Recording {
    pub id: String,
    pub title: String,
    pub length: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Track {
    pub position: i64,
    pub title: String,
    pub length: Option<i64>,
    #[serde(rename = "artist-credit", default)]
    pub artist_credit: Vec<ArtistCredit>,
    pub recording: Recording,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Medium {
    /// Absent from search results, which only carry track counts.
    #[serde(default = "first")]
    pub position: i64,
    pub format: Option<String>,
    #[serde(default)]
    pub tracks: Vec<Track>,
    #[serde(rename = "track-count", default)]
    pub track_count: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Label {
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LabelInfo {
    #[serde(rename = "catalog-number")]
    pub catalog_number: Option<String>,
    pub label: Option<Label>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Release {
    pub id: String,
    pub title: String,
    pub date: Option<String>,
    pub country: Option<String>,
    pub status: Option<String>,
    #[serde(rename = "artist-credit", default)]
    pub artist_credit: Vec<ArtistCredit>,
    #[serde(rename = "release-group")]
    pub release_group: Option<ReleaseGroup>,
    #[serde(rename = "label-info", default)]
    pub label_info: Vec<LabelInfo>,
    #[serde(default)]
    pub media: Vec<Medium>,
    /// Only present on search results.
    #[serde(default)]
    pub score: Option<i64>,
}

impl Release {
    pub fn track_count(&self) -> i64 {
        self.media.iter().map(|m| m.track_count.max(m.tracks.len() as i64)).sum()
    }

    pub fn artist(&self) -> String {
        credit_string(&self.artist_credit)
    }

    pub fn formats(&self) -> String {
        let mut formats: Vec<&str> = self.media.iter().filter_map(|m| m.format.as_deref()).collect();
        formats.dedup();
        formats.join("+")
    }
}

/// "Jay-Z & Linkin Park", rebuilt the way MusicBrainz displays it.
pub fn credit_string(credit: &[ArtistCredit]) -> String {
    credit.iter().map(|c| format!("{}{}", c.name, c.joinphrase)).collect()
}

fn first() -> i64 {
    1
}

#[derive(Deserialize)]
struct SearchResponse {
    releases: Vec<Release>,
}

#[derive(Deserialize)]
struct GroupSearchResponse {
    #[serde(rename = "release-groups")]
    release_groups: Vec<ReleaseGroup>,
}

impl<'a> Client<'a> {
    pub fn new(conn: &'a Connection) -> Result<Self> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS mb_cache (
                url        TEXT PRIMARY KEY,
                body       TEXT NOT NULL,
                fetched_at TEXT NOT NULL
             );",
        )?;
        let http = reqwest::blocking::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { http, conn, last: None })
    }

    /// Albums, EPs and singles by title and artist. One request.
    pub fn search_release_groups(&mut self, artist: &str, title: &str, limit: usize) -> Result<Vec<ReleaseGroup>> {
        let mut query = format!("releasegroup:\"{}\"", lucene_escape(title));
        if !artist.is_empty() {
            query.push_str(&format!(" AND artist:\"{}\"", lucene_escape(artist)));
        }
        let url = reqwest::Url::parse_with_params(
            &format!("{BASE}/release-group/"),
            &[("query", query.as_str()), ("fmt", "json"), ("limit", &limit.to_string())],
        )?;
        let body = self.get(url.as_str())?;
        let parsed: GroupSearchResponse = serde_json::from_str(&body).context("bad release-group search response")?;
        Ok(parsed.release_groups)
    }

    /// Every edition of a release group with full tracklists, in one request.
    /// MusicBrainz caps the page by total tracks, so a group with dozens of
    /// editions comes back partial; the first page is plenty to match on.
    pub fn group_releases(&mut self, group_id: &str) -> Result<Vec<Release>> {
        let url = format!(
            "{BASE}/release?release-group={group_id}&inc=recordings+artist-credits+labels+release-groups&limit=100&fmt=json"
        );
        let body = self.get(&url)?;
        let parsed: SearchResponse = serde_json::from_str(&body).context("bad release browse response")?;
        Ok(parsed.releases)
    }

    pub fn search_releases(&mut self, artist: &str, title: &str, limit: usize) -> Result<Vec<Release>> {
        let mut query = format!("release:\"{}\"", lucene_escape(title));
        if !artist.is_empty() {
            query.push_str(&format!(" AND artist:\"{}\"", lucene_escape(artist)));
        }
        let url = reqwest::Url::parse_with_params(
            &format!("{BASE}/release/"),
            &[("query", query.as_str()), ("fmt", "json"), ("limit", &limit.to_string())],
        )?;
        let body = self.get(url.as_str())?;
        let parsed: SearchResponse = serde_json::from_str(&body).context("bad search response")?;
        Ok(parsed.releases)
    }

    pub fn release(&mut self, mbid: &str) -> Result<Release> {
        let url = format!(
            "{BASE}/release/{mbid}?inc=recordings+artist-credits+release-groups+labels&fmt=json"
        );
        let body = self.get(&url)?;
        serde_json::from_str(&body).with_context(|| format!("bad release response for {mbid}"))
    }

    fn get(&mut self, url: &str) -> Result<String> {
        let cached: Option<String> = self
            .conn
            .query_row("SELECT body FROM mb_cache WHERE url = ?1", [url], |r| r.get(0))
            .optional()?;
        if let Some(body) = cached {
            return Ok(body);
        }
        for attempt in 0..4 {
            if let Some(last) = self.last {
                let wait = MIN_GAP.saturating_sub(last.elapsed());
                std::thread::sleep(wait);
            }
            self.last = Some(Instant::now());
            let response = self.http.get(url).send();
            let response = match response {
                Ok(r) => r,
                Err(e) if attempt < 3 => {
                    eprintln!("musicbrainz: {e}, retrying");
                    std::thread::sleep(Duration::from_secs(2 << attempt));
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            let status = response.status();
            if status.as_u16() == 503 || status.as_u16() == 429 {
                std::thread::sleep(Duration::from_secs(2 << attempt));
                continue;
            }
            if !status.is_success() {
                bail!("musicbrainz answered {status} for {url}");
            }
            let body = response.text()?;
            self.conn.execute(
                "INSERT OR REPLACE INTO mb_cache(url, body, fetched_at) VALUES (?1, ?2, ?3)",
                params![url, body, chrono::Utc::now().to_rfc3339()],
            )?;
            return Ok(body);
        }
        bail!("musicbrainz kept refusing {url}")
    }
}

fn lucene_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if "+-&|!(){}[]^\"~*?:\\/".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_lucene() {
        assert_eq!(lucene_escape("AC/DC: Live!"), "AC\\/DC\\: Live\\!");
    }

    #[test]
    fn parses_release_json() {
        let json = r#"{
            "id": "r1", "title": "Toxicity", "date": "2001-09-04", "country": "US",
            "artist-credit": [{"name": "System of a Down", "joinphrase": "",
                               "artist": {"id": "a1", "name": "System of a Down", "sort-name": "System of a Down"}}],
            "release-group": {"id": "g1", "primary-type": "Album", "secondary-types": [],
                              "first-release-date": "2001-09-04"},
            "label-info": [{"catalog-number": "AMR 62240", "label": {"name": "American"}}],
            "media": [{"position": 1, "format": "CD", "track-count": 1, "tracks": [
                {"position": 14, "title": "Aerials", "length": 371000,
                 "recording": {"id": "rec1", "title": "Aerials", "length": 371000}}]}]
        }"#;
        let r: Release = serde_json::from_str(json).unwrap();
        assert_eq!(r.track_count(), 1);
        assert_eq!(r.artist(), "System of a Down");
        assert_eq!(r.media[0].tracks[0].recording.id, "rec1");
    }
}
