//! A to-do list for tidying the library by hand, folder by folder: what the
//! catalog and the MusicBrainz matches say is wrong, and what to check.
//!
//! Read-only. Fix things in the files, `binyl scan --force`, run it again.

use anyhow::Result;
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use crate::matcher::text_similarity;
use crate::musicbrainz::{Client, Release};
use crate::tags::looks_mojibake;
use crate::ui::duration;

/// A title this close to a MusicBrainz title is the same song.
const SAME_TITLE: f64 = 0.85;
/// Lengths further apart than this are a different cut or a damaged file.
const LENGTH_SLACK_MS: i64 = 10_000;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    NotIdentified,
    Rejected,
    Unreviewed,
    Swapped,
    Renumber,
    Retitle,
    Extra,
    Length,
    Missing,
    NoAlbum,
    Mixed,
    Split,
    Duplicate,
    Encoding,
    LowQuality,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Kind::NotIdentified => "album not found on MusicBrainz",
            Kind::Rejected => "match you rejected",
            Kind::Unreviewed => "match not reviewed yet",
            Kind::Swapped => "titles swapped",
            Kind::Renumber => "wrong track number",
            Kind::Retitle => "wrong title",
            Kind::Extra => "song not on this album",
            Kind::Length => "length differs from the album",
            Kind::Missing => "songs missing from the album",
            Kind::NoAlbum => "no album tag",
            Kind::Mixed => "folder mixes several albums",
            Kind::Split => "album spread over several folders",
            Kind::Duplicate => "same song more than once",
            Kind::Encoding => "unreadable characters",
            Kind::LowQuality => "low bitrate",
        }
    }
}

struct Issue {
    kind: Kind,
    text: String,
}

#[derive(Default)]
struct Report {
    by_folder: BTreeMap<String, Vec<Issue>>,
}

impl Report {
    fn add(&mut self, folder: &str, kind: Kind, text: String) {
        self.by_folder
            .entry(folder.to_string())
            .or_default()
            .push(Issue { kind, text });
    }
}

struct LocalTrack {
    folder: String,
    file: String,
    number: Option<i64>,
    disc: Option<i64>,
    title: Option<String>,
    ms: i64,
}

pub fn run(conn: &Connection, output: Option<&Path>) -> Result<()> {
    let mut report = Report::default();
    let mut client = Client::new(conn)?;
    releases(conn, &mut client, &mut report)?;
    loose_tracks(conn, &mut report)?;
    folders(conn, &mut report)?;
    duplicates(conn, &mut report)?;
    files(conn, &mut report)?;

    let text = render(&report);
    match output {
        Some(path) => {
            std::fs::write(path, &text)?;
            println!(
                "{} folder(s) with something to fix, written to {}",
                report.by_folder.len(),
                path.display()
            );
        }
        None => print!("{text}"),
    }
    Ok(())
}

fn local_tracks(conn: &Connection, release_id: i64) -> Result<Vec<LocalTrack>> {
    let mut stmt = conn.prepare(
        "SELECT f.path, t.track_no, t.disc_no, t.title, COALESCE(t.duration_ms, 0)
           FROM tracks t JOIN files f ON f.track_id = t.id
          WHERE t.release_id = ?1 AND t.status = 'owned'
          ORDER BY t.disc_no, t.track_no, f.path",
    )?;
    let rows = stmt
        .query_map([release_id], |r| {
            let path: String = r.get(0)?;
            Ok(LocalTrack {
                folder: parent(&path),
                file: file_name(&path),
                number: r.get(1)?,
                disc: r.get(2)?,
                title: r.get(3)?,
                ms: r.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn parent(path: &str) -> String {
    Path::new(path)
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default()
}

fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// Every catalogued release, compared with the MusicBrainz edition it was
/// matched to, or flagged for not having one.
fn releases(conn: &Connection, client: &mut Client, report: &mut Report) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT r.id, COALESCE(a.name, '?'), r.title, m.status, m.mbid, m.score, m.release_json
           FROM releases r LEFT JOIN artists a ON a.id = r.artist_id
           LEFT JOIN matches m ON m.release_id = r.id
          WHERE EXISTS (SELECT 1 FROM tracks t WHERE t.release_id = r.id AND t.status = 'owned')",
    )?;
    type Row = (
        i64,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<f64>,
        Option<String>,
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
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;

    for (id, artist, title, status, mbid, score, json) in rows {
        let local = local_tracks(conn, id)?;
        let Some(folder) = local.first().map(|t| t.folder.clone()) else {
            continue;
        };
        let name = format!("{artist} - {title}");
        let release: Option<Release> = match (&json, &mbid) {
            (Some(j), _) => serde_json::from_str(j).ok(),
            (None, Some(m)) => client.release(m).ok(),
            _ => None,
        };
        let percent = score
            .map(|s| format!("{:.0}%", s * 100.0))
            .unwrap_or_default();
        let candidate = release
            .as_ref()
            .map(|r| {
                format!(
                    " Closest found: \"{} - {}\" ({percent}).",
                    r.artist(),
                    r.title
                )
            })
            .unwrap_or_default();
        match status.as_deref() {
            None | Some("none") => {
                report.add(
                    &folder,
                    Kind::NotIdentified,
                    format!("\"{name}\": check artist and album spelling, or it may simply not be catalogued.{candidate}"),
                );
                continue;
            }
            Some("rejected") => {
                report.add(&folder, Kind::Rejected, format!("\"{name}\".{candidate}"));
                continue;
            }
            Some("pending") => {
                report.add(
                    &folder,
                    Kind::Unreviewed,
                    format!("\"{name}\": run `binyl review`.{candidate}"),
                );
            }
            _ => {}
        }
        if let Some(release) = release {
            compare(&name, &local, &release, report);
        }
    }
    Ok(())
}

/// Track by track: is each file's title, number and length where the
/// release says it should be?
fn compare(name: &str, local: &[LocalTrack], release: &Release, report: &mut Report) {
    struct Remote<'a> {
        disc: i64,
        position: i64,
        /// Position counting across discs: 2-07 on a 10-track first disc is 17.
        overall: i64,
        title: &'a str,
        ms: Option<i64>,
        found: bool,
    }
    let mut remote: Vec<Remote> = release
        .media
        .iter()
        .flat_map(|m| {
            m.tracks.iter().map(move |t| Remote {
                disc: m.position,
                position: t.position,
                overall: 0,
                title: &t.title,
                ms: t.length.or(t.recording.length),
                found: false,
            })
        })
        .collect();
    for (i, r) in remote.iter_mut().enumerate() {
        r.overall = i as i64 + 1;
    }
    let multi_disc = release.media.len() > 1;
    let num = |disc: i64, n: i64| {
        if multi_disc {
            format!("{disc}-{n:02}")
        } else {
            format!("{n:02}")
        }
    };
    let close = |a: i64, b: Option<i64>| b.is_some_and(|b| (a - b).abs() <= 3_000);

    let mut strangers: Vec<&LocalTrack> = Vec::new();
    for track in local {
        let title = track.title.as_deref().unwrap_or("");
        // Where the file says it sits. Without a disc tag, a number counted
        // across discs ("17") or within any disc both count as right.
        let sits_at = |r: &Remote| match (track.disc, track.number) {
            (Some(d), Some(n)) => (r.disc == d && r.position == n) || (d <= 1 && r.overall == n),
            (None, Some(n)) => r.overall == n || (!multi_disc && r.position == n),
            _ => false,
        };
        let at_number = remote.iter().position(sits_at);
        // The slot the file sits in wins when its title fits too: deluxe
        // editions repeat titles ("I Am the Law" and its live take).
        let fits = |i: usize| text_similarity(title, remote[i].title) >= SAME_TITLE;
        let by_title = at_number.filter(|&j| fits(j)).or_else(|| {
            remote
                .iter()
                .enumerate()
                .map(|(i, r)| (i, text_similarity(title, r.title)))
                .filter(|(_, s)| *s >= SAME_TITLE)
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(i, _)| i)
        });

        match (by_title, at_number) {
            (Some(i), at) => {
                remote[i].found = true;
                let r = &remote[i];
                let same_place = at == Some(i);
                if !same_place {
                    // The title belongs elsewhere; if the audio fits the slot
                    // the file sits in, the titles were swapped, otherwise
                    // only the number is wrong.
                    match at.map(|j| &remote[j]) {
                        Some(slot) if close(track.ms, slot.ms) && !close(track.ms, r.ms) => report.add(
                            &track.folder,
                            Kind::Swapped,
                            format!(
                                "{name}: \"{}\" is titled \"{title}\" but plays like #{} \"{}\" ({}).",
                                track.file,
                                num(slot.disc, slot.position),
                                slot.title,
                                duration(track.ms)
                            ),
                        ),
                        _ => report.add(
                            &track.folder,
                            Kind::Renumber,
                            match track.number {
                                Some(n) => format!(
                                    "{name}: \"{}\" (\"{title}\") is #{} on the album, not #{n}.",
                                    track.file,
                                    num(r.disc, r.position)
                                ),
                                None => format!(
                                    "{name}: \"{}\" (\"{title}\") has no track number; it is #{}.",
                                    track.file,
                                    num(r.disc, r.position)
                                ),
                            },
                        ),
                    }
                } else if let Some(ms) = r.ms
                    && (track.ms - ms).abs() > LENGTH_SLACK_MS
                {
                    report.add(
                        &track.folder,
                        Kind::Length,
                        format!(
                            "{name}: \"{}\" runs {}, the album version {}. Different version, or cut short?",
                            track.file,
                            duration(track.ms),
                            duration(ms)
                        ),
                    );
                }
            }
            (None, Some(j)) if close(track.ms, remote[j].ms) => {
                remote[j].found = true;
                let r = &remote[j];
                report.add(
                    &track.folder,
                    Kind::Retitle,
                    format!(
                        "{name}: \"{}\" is titled \"{}\"; by position and length it is \"{}\".",
                        track.file,
                        if title.is_empty() { "(none)" } else { title },
                        r.title
                    ),
                );
            }
            _ => strangers.push(track),
        }
    }

    // A wrong title plus a wrong or missing number: the file looks foreign
    // and its song looks missing. If the lengths pick each other out alone,
    // it is the same recording under a bad title.
    let fits = |t: &LocalTrack, r: &Remote| {
        !r.found && t.disc.is_none_or(|d| d == r.disc || d <= 1) && t.ms > 0 && close(t.ms, r.ms)
    };
    for track in &strangers {
        let title = track.title.as_deref().unwrap_or("");
        let mut options = (0..remote.len()).filter(|&i| fits(track, &remote[i]));
        let unique = match (options.next(), options.next()) {
            (Some(i), None) if strangers.iter().filter(|t| fits(t, &remote[i])).count() == 1 => {
                Some(i)
            }
            _ => None,
        };
        match unique {
            Some(i) => {
                remote[i].found = true;
                let r = &remote[i];
                report.add(
                    &track.folder,
                    Kind::Retitle,
                    format!(
                        "{name}: \"{}\" is titled \"{}\"; by length it is #{} \"{}\".",
                        track.file,
                        if title.is_empty() { "(none)" } else { title },
                        num(r.disc, r.position),
                        r.title
                    ),
                );
            }
            None => report.add(
                &track.folder,
                Kind::Extra,
                format!(
                    "{name}: \"{}\" (\"{}\", {}) is not on this album. Bonus track, or belongs elsewhere?",
                    track.file,
                    if title.is_empty() { "no title" } else { title },
                    duration(track.ms)
                ),
            ),
        }
    }

    let missing: Vec<String> = remote
        .iter()
        .filter(|r| !r.found)
        .map(|r| format!("#{} \"{}\"", num(r.disc, r.position), r.title))
        .collect();
    // A lone song matched to its album is a song you keep on its own (it
    // goes to Singles), not an album you are short of.
    if !missing.is_empty()
        && local.len() > 1
        && let Some(folder) = local.first().map(|t| t.folder.as_str())
    {
        let list = if missing.len() <= 6 {
            missing.join(", ")
        } else {
            format!(
                "{}, … and {} more",
                missing[..5].join(", "),
                missing.len() - 5
            )
        };
        report.add(
            folder,
            Kind::Missing,
            format!(
                "{name}: you have {} of {}. Missing: {list}.",
                local.len(),
                remote.len()
            ),
        );
    }
}

fn loose_tracks(conn: &Connection, report: &mut Report) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT f.path, t.title FROM tracks t JOIN files f ON f.track_id = t.id
          WHERE t.status = 'owned' AND t.release_id IS NULL ORDER BY f.path",
    )?;
    for row in stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
    })? {
        let (path, title) = row?;
        report.add(
            &parent(&path),
            Kind::NoAlbum,
            format!(
                "\"{}\" ({}).",
                file_name(&path),
                title.unwrap_or_else(|| "no title".into())
            ),
        );
    }
    Ok(())
}

/// Folders holding tracks of several releases, and releases whose tracks
/// sit in several folders.
fn folders(conn: &Connection, report: &mut Report) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT f.path, COALESCE(a.name, '?') || ' - ' || r.title
                -- Two albums may share a title: Killswitch Engage (2000, 2009).
                || COALESCE(' (' || r.year || ')', '')
           FROM tracks t JOIN files f ON f.track_id = t.id
           JOIN releases r ON r.id = t.release_id LEFT JOIN artists a ON a.id = r.artist_id
          WHERE t.status = 'owned'",
    )?;
    let mut by_folder: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
    let mut by_release: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
    for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (path, release) = row?;
        let folder = parent(&path);
        *by_folder
            .entry(folder.clone())
            .or_default()
            .entry(release.clone())
            .or_default() += 1;
        *by_release
            .entry(release)
            .or_default()
            .entry(folder)
            .or_default() += 1;
    }
    let list = |m: &BTreeMap<String, usize>| {
        m.iter()
            .map(|(k, n)| format!("\"{k}\" ({n})"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    for (folder, releases) in &by_folder {
        // Singles hold songs of many releases by design.
        let singles = format!("/{}", crate::config::get().folders.singles);
        if releases.len() > 1 && !folder.ends_with(&singles) {
            report.add(
                folder,
                Kind::Mixed,
                format!("Album tags disagree: {}.", list(releases)),
            );
        }
    }
    for (release, folders) in &by_release {
        if folders.len() > 1 {
            let first = folders.keys().next().cloned().unwrap_or_default();
            let names: BTreeMap<String, usize> =
                folders.iter().map(|(f, n)| (file_name(f), *n)).collect();
            report.add(
                &first,
                Kind::Split,
                format!("\"{release}\" is in {}.", list(&names)),
            );
        }
    }
    Ok(())
}

fn duplicates(conn: &Connection, report: &mut Report) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT LOWER(COALESCE(t.artist_credit, '')), LOWER(t.title), f.path, f.bitrate_kbps,
                COALESCE(t.duration_ms, 0)
           FROM tracks t JOIN files f ON f.track_id = t.id
          WHERE t.status = 'owned' AND t.title IS NOT NULL
            AND (LOWER(COALESCE(t.artist_credit, '')), LOWER(t.title)) IN (
                SELECT LOWER(COALESCE(artist_credit, '')), LOWER(title) FROM tracks
                 WHERE status = 'owned' AND title IS NOT NULL
                 GROUP BY 1, 2 HAVING COUNT(*) > 1)
          ORDER BY 1, 2, f.bitrate_kbps DESC",
    )?;
    type Copies = Vec<(String, Option<i64>, i64)>;
    let mut groups: BTreeMap<(String, String), Copies> = BTreeMap::new();
    for row in stmt.query_map([], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
    })? {
        let (artist, title, path, kbps, ms): (String, String, String, Option<i64>, i64) = row?;
        groups
            .entry((artist, title))
            .or_default()
            .push((path, kbps, ms));
    }
    // Same title and artist is not enough: a live take or a remix runs a
    // different length. Copies within two seconds of each other are the
    // same recording.
    let clusters = groups.into_values().flat_map(|mut copies| {
        copies.sort_by_key(|c| c.2);
        let mut out: Vec<Copies> = Vec::new();
        for copy in copies {
            match out.last_mut() {
                Some(last) if (copy.2 - last[0].2).abs() <= 2_000 => last.push(copy),
                _ => out.push(vec![copy]),
            }
        }
        out.into_iter().filter(|c| c.len() > 1)
    });
    for copies in clusters {
        let where_: Vec<String> = copies
            .iter()
            .map(|(p, k, _)| {
                let folder = file_name(&parent(p));
                format!(
                    "\"{folder}/{}\" ({} kbps)",
                    file_name(p),
                    k.map(|k| k.to_string()).unwrap_or("?".into())
                )
            })
            .collect();
        report.add(
            &parent(&copies[0].0),
            Kind::Duplicate,
            format!(
                "{}. Same length: likely the same recording, keep the better one.",
                where_.join(" and ")
            ),
        );
    }
    Ok(())
}

/// Per-file problems: text that cannot be read and low bitrates, the
/// latter summed per folder since they are fixed by replacing the album.
fn files(conn: &Connection, report: &mut Report) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT f.path, t.title, t.artist_credit, f.bitrate_kbps
           FROM tracks t JOIN files f ON f.track_id = t.id WHERE t.status = 'owned' ORDER BY f.path",
    )?;
    let mut low: BTreeMap<String, (usize, i64)> = BTreeMap::new();
    for row in stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))? {
        let (path, title, artist, kbps): (String, Option<String>, Option<String>, Option<i64>) =
            row?;
        for text in [&title, &artist].into_iter().flatten() {
            if looks_mojibake(text) {
                report.add(
                    &parent(&path),
                    Kind::Encoding,
                    format!("\"{}\": \"{text}\".", file_name(&path)),
                );
                break;
            }
        }
        if let Some(k) = kbps
            && k < crate::config::get().quality.min_kbps
        {
            let entry = low.entry(parent(&path)).or_insert((0, i64::MAX));
            entry.0 += 1;
            entry.1 = entry.1.min(k);
        }
    }
    for (folder, (n, min)) in low {
        report.add(
            &folder,
            Kind::LowQuality,
            format!("{n} file(s), lowest {min} kbps. Worth replacing."),
        );
    }
    Ok(())
}

fn render(report: &Report) -> String {
    let mut counts: BTreeMap<Kind, usize> = BTreeMap::new();
    for issue in report.by_folder.values().flatten() {
        *counts.entry(issue.kind).or_default() += 1;
    }
    let mut out = String::new();
    let _ = writeln!(out, "# Library clean-up list\n");
    let _ = writeln!(
        out,
        "Generated by `binyl issues` on {}. Fix in the files, then `binyl scan --force <folder>` and \
         `binyl match --redo`, and run this again.\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M")
    );
    let _ = writeln!(out, "## Summary\n");
    for (kind, n) in &counts {
        let _ = writeln!(out, "- {}: {n}", kind.label());
    }
    let _ = writeln!(out, "\n## By folder\n");
    for (folder, issues) in &report.by_folder {
        let _ = writeln!(out, "### {folder}\n");
        let mut issues: Vec<&Issue> = issues.iter().collect();
        issues.sort_by_key(|i| i.kind);
        for issue in issues {
            let _ = writeln!(out, "- [ ] **{}**: {}", issue.kind.label(), issue.text);
        }
        let _ = writeln!(out);
    }
    out
}
