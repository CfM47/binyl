//! A small MusicBrainz client: release search and release lookup.
//!
//! MusicBrainz allows one request per second from an anonymous client. Every
//! response is cached in the catalog, so re-scoring after a tweak to the
//! matcher costs no requests at all.
// Some fields are read only once matches are applied to the catalog.
#![allow(dead_code)]

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const BASE: &str = "https://musicbrainz.org/ws/2";
/// How binyl introduces itself: MusicBrainz asks for a way to reach the
/// person behind heavy use, so a configured contact goes first.
pub fn user_agent() -> String {
    let contact = crate::config::get()
        .musicbrainz
        .contact
        .clone()
        .unwrap_or_else(|| env!("CARGO_PKG_REPOSITORY").to_string());
    format!("binyl/{} ( {contact} )", env!("CARGO_PKG_VERSION"))
}
const MIN_GAP: Duration = Duration::from_millis(1100);

pub struct Client<'a> {
    http: reqwest::blocking::Client,
    conn: &'a Connection,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtistCredit {
    pub name: String,
    #[serde(default)]
    pub joinphrase: String,
    pub artist: Artist,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Artist {
    pub id: String,
    pub name: String,
    #[serde(rename = "sort-name", default)]
    pub sort_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Recording {
    pub id: String,
    pub title: String,
    pub length: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub position: i64,
    pub title: String,
    pub length: Option<i64>,
    #[serde(rename = "artist-credit", default)]
    pub artist_credit: Vec<ArtistCredit>,
    pub recording: Recording,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Label {
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LabelInfo {
    #[serde(rename = "catalog-number")]
    pub catalog_number: Option<String>,
    pub label: Option<Label>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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
        self.media
            .iter()
            .map(|m| m.track_count.max(m.tracks.len() as i64))
            .sum()
    }

    pub fn artist(&self) -> String {
        credit_string(&self.artist_credit)
    }

    pub fn formats(&self) -> String {
        let mut formats: Vec<&str> = self
            .media
            .iter()
            .filter_map(|m| m.format.as_deref())
            .collect();
        formats.dedup();
        formats.join("+")
    }
}

/// "Jay-Z & Linkin Park", rebuilt the way MusicBrainz displays it.
pub fn credit_string(credit: &[ArtistCredit]) -> String {
    credit
        .iter()
        .map(|c| format!("{}{}", c.name, c.joinphrase))
        .collect()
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
            .user_agent(user_agent())
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { http, conn })
    }

    /// Albums, EPs and singles by title and artist. One request.
    pub fn search_release_groups(
        &mut self,
        artist: &str,
        title: &str,
        limit: usize,
    ) -> Result<Vec<ReleaseGroup>> {
        self.group_query(
            artist,
            &format!("releasegroup:\"{}\"", lucene_escape(title)),
            limit,
        )
    }

    /// The same search with every title word fuzzy, for typos in folder
    /// names ("Reing in Blood"). Costs one more request, so only on a miss.
    pub fn fuzzy_release_groups(
        &mut self,
        artist: &str,
        title: &str,
        limit: usize,
    ) -> Result<Vec<ReleaseGroup>> {
        // Split on punctuation too: "No.4" is the words "No" and "4" to the
        // index, never the one word "No.4".
        let words: Vec<String> = title
            .split(|c: char| !c.is_alphanumeric() && c != '\'')
            .map(lucene_escape)
            .filter(|w| !w.is_empty())
            .map(|w| {
                if w.chars().count() > 3 {
                    format!("{w}~")
                } else {
                    w
                }
            })
            .collect();
        if words.is_empty() {
            return Ok(vec![]);
        }
        self.group_query(
            artist,
            &format!("releasegroup:({})", words.join(" ")),
            limit,
        )
    }

    fn group_query(
        &mut self,
        artist: &str,
        title_clause: &str,
        limit: usize,
    ) -> Result<Vec<ReleaseGroup>> {
        let mut query = title_clause.to_string();
        if !artist.is_empty() {
            query.push_str(&format!(" AND artist:\"{}\"", lucene_escape(artist)));
        }
        let url = reqwest::Url::parse_with_params(
            &format!("{BASE}/release-group/"),
            &[
                ("query", query.as_str()),
                ("fmt", "json"),
                ("limit", &limit.to_string()),
            ],
        )?;
        let body = self.get(url.as_str())?;
        let parsed: GroupSearchResponse =
            serde_json::from_str(&body).context("bad release-group search response")?;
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
        let parsed: SearchResponse =
            serde_json::from_str(&body).context("bad release browse response")?;
        Ok(parsed.releases)
    }

    pub fn search_releases(
        &mut self,
        artist: &str,
        title: &str,
        limit: usize,
    ) -> Result<Vec<Release>> {
        let mut query = format!("release:\"{}\"", lucene_escape(title));
        if !artist.is_empty() {
            query.push_str(&format!(" AND artist:\"{}\"", lucene_escape(artist)));
        }
        let url = reqwest::Url::parse_with_params(
            &format!("{BASE}/release/"),
            &[
                ("query", query.as_str()),
                ("fmt", "json"),
                ("limit", &limit.to_string()),
            ],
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

    /// An artist's albums as MusicBrainz lists them on their page (groups
    /// with only bootlegs left out). Asked again once a week: new albums are
    /// the point.
    pub fn artist_albums(&mut self, artist_mbid: &str) -> Result<Vec<ReleaseGroup>> {
        #[derive(Deserialize)]
        struct Page {
            #[serde(rename = "release-groups")]
            release_groups: Vec<ReleaseGroup>,
            #[serde(rename = "release-group-count")]
            count: usize,
        }
        let mut all = Vec::new();
        loop {
            let url = format!(
                "{BASE}/release-group?artist={artist_mbid}&type=album&release-group-status=website-default&limit=100&offset={}&fmt=json",
                all.len()
            );
            let body = self.get_fresh(&url, chrono::Duration::days(7))?;
            let page: Page = serde_json::from_str(&body).context("bad release-group browse")?;
            let got = page.release_groups.len();
            all.extend(page.release_groups);
            if got == 0 || all.len() >= page.count {
                return Ok(all);
            }
        }
    }

    fn get(&mut self, url: &str) -> Result<String> {
        self.get_fresh(url, chrono::Duration::MAX)
    }

    /// A cached answer younger than `max_age`, else a new one.
    fn get_fresh(&mut self, url: &str, max_age: chrono::Duration) -> Result<String> {
        let cached: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT body, fetched_at FROM mb_cache WHERE url = ?1",
                [url],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((body, fetched)) = cached {
            let age = chrono::DateTime::parse_from_rfc3339(&fetched)
                .map(|t| chrono::Utc::now().signed_duration_since(t))
                .unwrap_or_default();
            if age < max_age {
                return Ok(body);
            }
        }
        // MusicBrainz answers 503 both when we go too fast and when it is
        // simply busy; give it up to a minute before giving up on a request.
        for attempt in 0..6 {
            wait_turn();
            let response = self.http.get(url).send();
            let response = match response {
                Ok(r) => r,
                Err(e) if attempt < 5 => {
                    eprintln!("musicbrainz: {e}, retrying");
                    back_off(Duration::from_secs(1 << attempt));
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            let status = response.status();
            if status.as_u16() == 503 || status.as_u16() == 429 {
                back_off(Duration::from_secs(1 << attempt));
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

/// When the next request may start, shared by every client in the process.
/// Requests are paced by when they start, not when they finish: a slow
/// response does not hold the next one back, so a few workers in flight
/// keep the pipe full at exactly one request a second.
static NEXT_SLOT: Mutex<Option<Instant>> = Mutex::new(None);

fn wait_turn() {
    let now = Instant::now();
    let slot = {
        let mut next = NEXT_SLOT.lock().unwrap_or_else(|e| e.into_inner());
        let slot = next.map_or(now, |n| n.max(now));
        *next = Some(slot + MIN_GAP);
        slot
    };
    std::thread::sleep(slot.saturating_duration_since(now));
}

/// MusicBrainz said slow down: push every worker's next request back.
fn back_off(by: Duration) {
    let mut next = NEXT_SLOT.lock().unwrap_or_else(|e| e.into_inner());
    let later = Instant::now() + by;
    *next = Some(next.map_or(later, |n| n.max(later)));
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
