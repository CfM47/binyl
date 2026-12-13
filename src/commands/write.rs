//! Write what the catalog knows into the files' own tags, so every player
//! shows it. Only releases taken in with `binyl apply` are written, and
//! only the fields binyl owns: genre, comments and lyrics stay. A song
//! without cover art gets its album's front cover; one it has is kept.

use anyhow::{Context, Result};
use lofty::config::{ParseOptions, ParsingMode, WriteOptions};
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::probe::Probe;
use lofty::tag::{ItemKey, Tag, TagType};
use rusqlite::{Connection, params};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::UNIX_EPOCH;

use crate::covers::{Cover, Finder, sniff};
use crate::tags::{Stack, stacked_id3v2};
use crate::ui;

/// What one file should say. `None` leaves the field as the file has it.
#[derive(Debug, Default)]
struct Wanted {
    title: Option<String>,
    artist: Option<String>,
    artist_sort: Option<String>,
    album: String,
    album_artist: Option<String>,
    album_artist_sort: Option<String>,
    track: Option<u32>,
    track_total: Option<u32>,
    disc: Option<u32>,
    disc_total: Option<u32>,
    year: Option<i64>,
    label: Option<String>,
    release_type: Option<String>,
    recording_mbid: Option<String>,
    release_mbid: Option<String>,
    group_mbid: Option<String>,
    artist_mbid: Option<String>,
    album_artist_mbid: Option<String>,
    /// Only for a song with no picture at all, unless `replace_cover`.
    cover: Option<Rc<Cover>>,
    /// Put `cover` in place of the song's front cover.
    replace_cover: bool,
}

/// Put `cover` in place of a song's front cover (other pictures stay), saved
/// the safe way. Returns what changed; empty when it already had it.
pub fn set_cover(path: &Path, cover: Rc<Cover>) -> Result<Diff> {
    let wanted = Wanted {
        cover: Some(cover),
        replace_cover: true,
        ..Default::default()
    };
    write_one(path, &wanted, false)
}

struct Target {
    track_id: String,
    path: String,
    release_id: i64,
    has_cover: bool,
    wanted: Wanted,
}

/// What one pass over the files found.
#[derive(Default)]
struct Outcome {
    /// Indices of the targets whose tags change.
    changed: Vec<usize>,
    same: usize,
    failed: Vec<(String, String)>,
    /// Files of one folder share their album fields: shown once.
    by_folder: Vec<(String, Vec<(String, Diff)>)>,
}

pub fn run(conn: &Connection, query: &str, dry_run: bool) -> Result<()> {
    let mut targets = targets(conn, query)?;
    if targets.is_empty() {
        println!("Nothing to write.");
        ui::next(
            "binyl apply",
            "takes accepted matches into the catalog first",
        );
        return Ok(());
    }
    let coverless = add_covers(conn, &mut targets)?;
    // Read everything first, so the changes are shown before any is made.
    let all: Vec<usize> = (0..targets.len()).collect();
    let preview = pass(conn, &targets, &all, true)?;
    show_changes(&preview.by_folder);
    println!();
    let changed = preview.changed.len();
    println!(
        "{} file(s) to change, {} already right.",
        if changed > 0 {
            ui::warn(changed)
        } else {
            ui::good(changed)
        },
        preview.same
    );
    report_failed(&preview.failed);
    report_coverless(&coverless);
    if changed == 0 {
        println!("{}", ui::good("Every file's tags match the catalog."));
        return Ok(());
    }
    if dry_run {
        println!("Nothing written (--dry-run).");
        return Ok(());
    }
    if !ui::confirm(&format!("Write the tags of {changed} file(s)?"))? {
        return Ok(());
    }
    let done = pass(conn, &targets, &preview.changed, false)?;
    println!(
        "{}",
        ui::good(format!("{} file(s) written.", done.changed.len()))
    );
    report_failed(&done.failed);
    ui::next("binyl organize", "moves the files into their folders");
    Ok(())
}

/// Read (and unless `dry_run`, write) the tags of the chosen targets.
fn pass(conn: &Connection, targets: &[Target], chosen: &[usize], dry_run: bool) -> Result<Outcome> {
    let mut out = Outcome::default();
    // Every save rewrites a whole file: thousands take minutes.
    let bar = ui::progress(
        chosen.len(),
        if dry_run {
            "reading tags"
        } else {
            "writing tags"
        },
    );
    for &i in chosen {
        bar.inc(1);
        let target = &targets[i];
        let path = Path::new(&target.path);
        let parent = path
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let diff = match write_one(path, &target.wanted, dry_run) {
            Ok(d) => d,
            Err(e) => {
                out.failed.push((target.path.clone(), format!("{e:#}")));
                continue;
            }
        };
        if diff.is_empty() {
            out.same += 1;
            continue;
        }
        out.changed.push(i);
        if !dry_run {
            remember(conn, target, diff.iter().any(|(f, _, _)| *f == "cover"))?;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        match out.by_folder.last_mut() {
            Some((folder, files)) if *folder == parent => files.push((name, diff)),
            _ => out.by_folder.push((parent, vec![(name, diff)])),
        }
    }
    bar.finish_and_clear();
    Ok(out)
}

fn show_changes(by_folder: &[(String, Vec<(String, Diff)>)]) {
    for (folder, files) in by_folder.iter().take(ui::shown()) {
        println!("\n{}", ui::heading(folder));
        // A change made the same way to every file is said once.
        let shared = |field: &str, new: &str| {
            files.len() > 1
                && files
                    .iter()
                    .all(|(_, d)| d.iter().any(|(f, _, n)| *f == field && n == new))
        };
        let mut common: Vec<(&str, String, &str)> = Vec::new();
        for (_, diff) in files {
            for (field, old, new) in diff.iter().filter(|(f, _, n)| shared(f, n)) {
                match common.iter_mut().find(|c| c.0 == *field) {
                    Some(c) if c.1 != show(old) => c.1 = "(varies)".into(),
                    Some(_) => {}
                    None => common.push((field, show(old), new)),
                }
            }
        }
        if !common.is_empty() {
            println!("  every file:");
            for (field, old, new) in &common {
                println!("      {field:<18} {}  →  {new}", ui::dim(old));
            }
        }
        for (name, diff) in files {
            let own: Vec<_> = diff.iter().filter(|(f, _, n)| !shared(f, n)).collect();
            if own.is_empty() {
                continue;
            }
            println!("  {name}");
            for (field, old, new) in own {
                println!("      {field:<18} {}  →  {new}", ui::dim(show(old)));
            }
        }
    }
    if by_folder.len() > ui::shown() {
        println!(
            "\n{}",
            ui::dim(format!(
                "… and {} more folder(s) (-v shows all)",
                by_folder.len() - ui::shown()
            ))
        );
    }
}

fn report_failed(failed: &[(String, String)]) {
    if failed.is_empty() {
        return;
    }
    println!(
        "{}",
        ui::bad(format!(
            "{} file(s) skipped, their tags could not be read safely:",
            failed.len()
        ))
    );
    // Grouped by cause: a few causes explain hundreds of files.
    let mut causes: Vec<(String, Vec<&str>)> = Vec::new();
    for (path, err) in failed {
        let cause = err.trim_start_matches("tag not readable: ").to_string();
        match causes.iter_mut().find(|c| c.0 == cause) {
            Some(c) => c.1.push(path),
            None => causes.push((cause, vec![path])),
        }
    }
    causes.sort_by_key(|c| std::cmp::Reverse(c.1.len()));
    let lines: Vec<String> = causes
        .iter()
        .map(|(cause, paths)| format!("{} × {cause}, e.g. {}", paths.len(), paths[0]))
        .collect();
    ui::list(&lines);
}

fn report_coverless(coverless: &[String]) {
    if coverless.is_empty() {
        return;
    }
    println!(
        "{}",
        ui::warn(format!(
            "{} album(s) have songs without a cover, and none was found:",
            coverless.len()
        ))
    );
    ui::list(coverless);
}

/// Look up one front cover per album that has songs without any, and hand
/// it to those songs. Returns the albums no cover was found for.
fn add_covers(conn: &Connection, targets: &mut [Target]) -> Result<Vec<String>> {
    if !crate::config::get().write.covers {
        return Ok(Vec::new());
    }
    let mut wanted: Vec<i64> = targets
        .iter()
        .filter(|t| !t.has_cover)
        .map(|t| t.release_id)
        .collect();
    wanted.sort();
    wanted.dedup();
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let finder = Finder::new()?;
    let mut found: HashMap<i64, Rc<Cover>> = HashMap::new();
    let mut missing = Vec::new();
    let bar = ui::progress(wanted.len(), "looking for covers");
    for id in wanted {
        bar.inc(1);
        match finder.find(conn, id)? {
            Some(cover) => {
                found.insert(id, Rc::new(cover));
            }
            None => missing.push(id),
        }
    }
    bar.finish_and_clear();
    for t in targets.iter_mut().filter(|t| !t.has_cover) {
        t.wanted.cover = found.get(&t.release_id).cloned();
    }
    let mut names = Vec::new();
    for id in missing {
        if let Some(t) = targets.iter().find(|t| t.release_id == id) {
            let folder = Path::new(&t.path)
                .parent()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            names.push(format!("{} ({folder})", t.wanted.album));
        }
    }
    Ok(names)
}

fn targets(conn: &Connection, query: &str) -> Result<Vec<Target>> {
    let mut stmt = conn.prepare(
        "SELECT t.id, f.path, t.title, t.artist_credit, t.disc_no, t.track_no, t.track_total,
                t.mbid, r.title, r.artist_credit, r.year, r.label, r.release_type, r.disc_total,
                r.mbid, r.group_mbid, ra.sort_name, ra.mbid,
                (SELECT a.sort_name FROM track_artists ta JOIN artists a ON a.id = ta.artist_id
                  WHERE ta.track_id = t.id AND ta.role = 'main' ORDER BY ta.position LIMIT 1),
                (SELECT a.mbid FROM track_artists ta JOIN artists a ON a.id = ta.artist_id
                  WHERE ta.track_id = t.id AND ta.role = 'main' ORDER BY ta.position LIMIT 1),
                (SELECT group_concat(name, ' & ') FROM (
                   SELECT a.name FROM track_artists ta JOIN artists a ON a.id = ta.artist_id
                    WHERE ta.track_id = t.id AND ta.role = 'featured' ORDER BY ta.position)),
                r.id, f.has_embedded_cover
           FROM tracks t
           JOIN files f ON f.track_id = t.id
           JOIN releases r ON r.id = t.release_id
           LEFT JOIN artists ra ON ra.id = r.artist_id
          WHERE t.status = 'owned'
            -- Only `binyl apply` sets the group id: the release was taken in.
            AND r.group_mbid IS NOT NULL
            AND (COALESCE(ra.name, '') || ' ' || r.title) LIKE '%' || ?1 || '%'
          ORDER BY f.path",
    )?;
    let rows = stmt
        .query_map([query], |r| {
            let recording: Option<String> = r.get(7)?;
            // A file the match left unpaired (a bonus track, a stranger)
            // only gets the album's fields; its own stay as they are.
            let paired = recording.is_some();
            let only_paired = |v: Option<String>| if paired { v } else { None };
            let number = |v: Option<i64>| {
                if paired {
                    v.and_then(|n| u32::try_from(n).ok())
                } else {
                    None
                }
            };
            let featured: Option<String> = r.get(20)?;
            let title: Option<String> = r.get(2)?;
            let title = title.map(|t| with_featured(&t, featured.as_deref()));
            let release_type: Option<String> = r.get(12)?;
            Ok(Target {
                track_id: r.get(0)?,
                path: r.get(1)?,
                release_id: r.get(21)?,
                has_cover: r.get(22)?,
                wanted: Wanted {
                    title: only_paired(title),
                    artist: only_paired(r.get(3)?),
                    artist_sort: only_paired(r.get(18)?),
                    disc: number(r.get(4)?),
                    track: number(r.get(5)?),
                    track_total: number(r.get(6)?),
                    recording_mbid: recording,
                    album: r.get(8)?,
                    album_artist: r.get(9)?,
                    year: r.get(10)?,
                    label: r.get(11)?,
                    release_type: release_type.map(|t| t.to_lowercase().replace(", ", "; ")),
                    disc_total: r
                        .get::<_, Option<i64>>(13)?
                        .and_then(|n| u32::try_from(n).ok()),
                    release_mbid: r.get(14)?,
                    group_mbid: r.get(15)?,
                    album_artist_sort: r.get(16)?,
                    album_artist_mbid: r.get(17)?,
                    artist_mbid: only_paired(r.get(19)?),
                    cover: None,
                    replace_cover: false,
                },
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// "Love the Way You Lie" with Rihanna as guest reads
/// "Love the Way You Lie (feat. Rihanna)", unless the title already says so.
pub(crate) fn with_featured(title: &str, featured: Option<&str>) -> String {
    match featured {
        Some(guests) if !guests.is_empty() => {
            let lower = title.to_lowercase();
            if ["feat.", "feat ", "ft.", "featuring"]
                .iter()
                .any(|m| lower.contains(m))
            {
                title.to_string()
            } else {
                format!("{title} (feat. {guests})")
            }
        }
        _ => title.to_string(),
    }
}

pub(crate) type Diff = Vec<(&'static str, String, String)>;

/// An old value as the reader should see it: stray padding made visible.
fn show(old: &str) -> String {
    if old.is_empty() {
        "(empty)".into()
    } else if old.trim() != old {
        format!("{:?}", old)
    } else {
        old.to_string()
    }
}

/// Bring every tag in the file (ID3v2 and a stale ID3v1, say) in line with
/// `wanted`, and report what changed. With `dry_run`, nothing is saved.
fn write_one(path: &Path, wanted: &Wanted, dry_run: bool) -> Result<Diff> {
    // Some rippers stack a second ID3v2 tag behind the first. Readers
    // disagree on which one counts, and a save rewrites only one, so the two
    // are folded into the first (the full one) on a copy before anything else.
    let stack = stacked_id3v2(path)?;
    if stack.is_none() {
        let diff = write_tags(path, wanted, true)?;
        if dry_run || diff.is_empty() {
            return Ok(diff);
        }
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let work = if dry_run {
        std::env::temp_dir().join(format!("binyl-{}-{name}", uuid::Uuid::new_v4()))
    } else {
        // Saves go to a copy in the same folder, so the file is replaced in
        // one rename once the copy is complete, never left half-written. Same
        // extension, so the format is still recognised.
        path.with_file_name(format!(".binyl-tmp-{name}"))
    };
    let result = (|| {
        copy_without(path, &work, stack)?;
        let mut diff = write_tags(&work, wanted, dry_run)?;
        if let Some(stack) = stack {
            diff.insert(
                0,
                (
                    "stacked tags",
                    format!("{} ID3v2 tags", stack.count),
                    "folded into one".into(),
                ),
            );
        }
        if !dry_run {
            std::fs::rename(&work, path).context("could not replace the file")?;
        }
        Ok(diff)
    })();
    if work.exists() {
        let _ = std::fs::remove_file(&work);
    }
    result
}

/// Copy `from` to `to`, without the tags stacked behind the first one.
fn copy_without(from: &Path, to: &Path, stack: Option<Stack>) -> Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let mut src = std::fs::File::open(from)?;
    let mut dst = std::fs::File::create(to)?;
    if let Some(stack) = stack {
        std::io::copy(&mut (&mut src).take(stack.first_end), &mut dst)?;
        src.seek(SeekFrom::Start(stack.last_end))?;
    }
    std::io::copy(&mut src, &mut dst)?;
    dst.flush()?;
    dst.sync_all()?;
    Ok(())
}

/// Parse errors in places binyl rewrites or that hold nothing.
const HARMLESS: &[&str] = &[
    "frame 'TIPL'",
    "frame 'TYER'",
    "frame 'TDRC'",
    "frame 'TDAT'",
    "frame 'TORY'",
    "frame 'TDOR'",
    "Id3v1 tag",
    "Lyrics3v2 tag",
];

fn write_tags(path: &Path, wanted: &Wanted, dry_run: bool) -> Result<Diff> {
    // Strict parsing: a tag lofty can only half-read would be written back
    // without the half it dropped.
    let read = |mode| {
        Probe::open(path)?
            .options(ParseOptions::new().parsing_mode(mode))
            .read()
    };
    let mut file = match read(ParsingMode::Strict) {
        Ok(f) => f,
        Err(e) => {
            let e = anyhow::Error::new(e);
            // Broken bits binyl replaces anyway (a date, an ID3v1 tail, an
            // empty credits list) are not worth refusing the file over.
            let text = format!("{e:#}");
            if !HARMLESS.iter().any(|h| text.contains(h)) {
                return Err(e.context("tag not readable"));
            }
            read(ParsingMode::Relaxed).context("tag not readable")?
        }
    };
    if file.primary_tag().is_none() {
        let kind = file.primary_tag_type();
        file.insert_tag(Tag::new(kind));
    }
    let primary = file.primary_tag_type();
    let kinds: Vec<_> = file.tags().iter().map(|t| t.tag_type()).collect();
    let mut diff = Diff::new();
    for kind in kinds {
        let Some(tag) = file.tag_mut(kind) else {
            continue;
        };
        let changes = apply(tag, wanted);
        if kind == primary {
            diff = changes;
        }
    }
    if !diff.is_empty()
        && !dry_run
        && let Err(e) = file.save_to_path(path, WriteOptions::default())
    {
        let e = anyhow::Error::new(e);
        // lofty keeps the ID3v2 frames it read and writes them back, an
        // impossible date ("1996-96-00") too, which it then refuses.
        // Drop that date from the file and go again: the right year is
        // part of what gets written.
        if format!("{e:#}").contains("exceeds its limits") && drop_impossible_date(path)? {
            drop(file);
            return write_tags(path, wanted, dry_run);
        }
        return Err(e.context("could not save"));
    }
    Ok(diff)
}

/// Remove an ID3v2 recording date whose month or day cannot exist. Says
/// whether there was one.
fn drop_impossible_date(path: &Path) -> Result<bool> {
    use lofty::mpeg::MpegFile;
    use lofty::tag::{Accessor, TagExt};
    let mut file = MpegFile::read_from(
        &mut std::fs::File::open(path)?,
        ParseOptions::new().parsing_mode(ParsingMode::Relaxed),
    )?;
    let Some(tag) = file.id3v2_mut() else {
        return Ok(false);
    };
    let impossible = tag.date().is_some_and(|d| {
        d.month.is_some_and(|m| !(1..=12).contains(&m))
            || d.day.is_some_and(|n| !(1..=31).contains(&n))
    });
    if impossible {
        tag.remove_date();
        tag.save_to_path(path, WriteOptions::default())?;
    }
    Ok(impossible)
}

fn apply(tag: &mut Tag, wanted: &Wanted) -> Diff {
    let mut diff = Diff::new();
    let mut text = |tag: &mut Tag, field: &'static str, key: ItemKey, value: Option<&str>| {
        let Some(value) = value.filter(|v| !v.is_empty()) else {
            return;
        };
        let old = tag.get_string(key).unwrap_or_default().to_string();
        if old != value {
            diff.push((field, old, value.to_string()));
            tag.insert_text(key, value.to_string());
        }
    };
    text(tag, "title", ItemKey::TrackTitle, wanted.title.as_deref());
    text(
        tag,
        "artist",
        ItemKey::TrackArtist,
        wanted.artist.as_deref(),
    );
    text(
        tag,
        "artist sort",
        ItemKey::TrackArtistSortOrder,
        wanted.artist_sort.as_deref(),
    );
    text(tag, "album", ItemKey::AlbumTitle, Some(&wanted.album));
    // Stale sort fields would file the song under its old name.
    for (field, key, value) in [
        (
            "title sort",
            ItemKey::TrackTitleSortOrder,
            wanted.title.as_deref(),
        ),
        (
            "album sort",
            ItemKey::AlbumTitleSortOrder,
            Some(wanted.album.as_str()),
        ),
    ] {
        if tag.get_string(key).is_some() {
            text(tag, field, key, value);
        }
    }
    text(
        tag,
        "album artist",
        ItemKey::AlbumArtist,
        wanted.album_artist.as_deref(),
    );
    text(
        tag,
        "album artist sort",
        ItemKey::AlbumArtistSortOrder,
        wanted.album_artist_sort.as_deref(),
    );
    let numbers = [
        ("track", ItemKey::TrackNumber, wanted.track),
        ("tracks", ItemKey::TrackTotal, wanted.track_total),
        ("disc", ItemKey::DiscNumber, wanted.disc),
        ("discs", ItemKey::DiscTotal, wanted.disc_total),
    ];
    for (field, key, value) in numbers {
        let value = value.map(|n| n.to_string());
        // "01" and "1" are the same track number.
        let old = tag.get_string(key).unwrap_or_default();
        if value
            .as_deref()
            .is_some_and(|v| old.trim_start_matches('0') != v.trim_start_matches('0'))
        {
            text(tag, field, key, value.as_deref());
        }
    }
    let year = wanted.year.map(|y| y.to_string());
    let old_year = tag.get_string(ItemKey::RecordingDate).unwrap_or_default();
    // Keep a full date that already starts with the right year, if it is a
    // real date: "1996-96-00" cannot even be saved back.
    if year
        .as_deref()
        .is_some_and(|y| !old_year.starts_with(y) || !is_date(old_year))
    {
        text(tag, "year", ItemKey::RecordingDate, year.as_deref());
    }
    text(
        tag,
        "original year",
        ItemKey::OriginalReleaseDate,
        year.as_deref(),
    );
    // ID3v2 saves a label as TPUB, which reads back as the publisher.
    let label_now = tag
        .get_string(ItemKey::Label)
        .or(tag.get_string(ItemKey::Publisher));
    if wanted.label.as_deref() != label_now {
        text(tag, "label", ItemKey::Label, wanted.label.as_deref());
        // An empty publisher would otherwise win the TPUB frame on save.
        if let Some(label) = wanted.label.as_deref()
            && tag.get_string(ItemKey::Publisher).is_some()
        {
            tag.insert_text(ItemKey::Publisher, label.to_string());
        }
    }
    text(
        tag,
        "release type",
        ItemKey::MusicBrainzReleaseType,
        wanted.release_type.as_deref(),
    );
    text(
        tag,
        "recording id",
        ItemKey::MusicBrainzRecordingId,
        wanted.recording_mbid.as_deref(),
    );
    text(
        tag,
        "release id",
        ItemKey::MusicBrainzReleaseId,
        wanted.release_mbid.as_deref(),
    );
    text(
        tag,
        "release group id",
        ItemKey::MusicBrainzReleaseGroupId,
        wanted.group_mbid.as_deref(),
    );
    text(
        tag,
        "artist id",
        ItemKey::MusicBrainzArtistId,
        wanted.artist_mbid.as_deref(),
    );
    text(
        tag,
        "album artist id",
        ItemKey::MusicBrainzReleaseArtistId,
        wanted.album_artist_mbid.as_deref(),
    );
    // A comment whose language code is garbage cannot be saved back: mark
    // it as of no stated language, as taggers do.
    let comments: Vec<_> = tag.take(ItemKey::Comment).collect();
    for mut item in comments {
        if !item.lang().iter().all(u8::is_ascii_alphabetic) {
            diff.push((
                "comment language",
                String::from_utf8_lossy(item.lang()).into_owned(),
                "XXX".into(),
            ));
            item.set_lang(*b"XXX");
        }
        tag.push(item);
    }
    // A picture saved without its image type is skipped by strict readers
    // (ffprobe, some players): name the type its bytes have.
    for i in 0..tag.pictures().len() {
        let p = &tag.pictures()[i];
        if matches!(p.mime_type(), None | Some(MimeType::Unknown(_))) {
            let mime = sniff(p.data());
            let fixed = Picture::unchecked(p.data().to_vec())
                .pic_type(p.pic_type())
                .mime_type(mime.clone())
                .build();
            diff.push(("cover", "(no image type)".into(), format!("{mime}")));
            tag.set_picture(i, fixed);
        }
    }
    // A new front cover, in place of the one there (or of the only picture).
    if let Some(cover) = &wanted.cover
        && wanted.replace_cover
        && tag.tag_type() != TagType::Id3v1
    {
        let front = tag
            .pictures()
            .iter()
            .position(|p| p.pic_type() == PictureType::CoverFront)
            .or_else(|| (!tag.pictures().is_empty()).then_some(0));
        let picture = Picture::unchecked(cover.data.clone())
            .pic_type(PictureType::CoverFront)
            .mime_type(cover.mime.clone())
            .build();
        let describe = |data: &[u8]| match crate::covers::dimensions(data) {
            Some((w, h)) => format!("{w}×{h}, {} KB", data.len() / 1024),
            None => format!("{} KB", data.len() / 1024),
        };
        match front {
            Some(i) if tag.pictures()[i].data() == cover.data.as_slice() => {}
            Some(i) => {
                let old = describe(tag.pictures()[i].data());
                tag.set_picture(i, picture);
                diff.push(("cover", old, describe(&cover.data)));
            }
            None => {
                tag.push_picture(picture);
                diff.push(("cover", String::new(), describe(&cover.data)));
            }
        }
        return diff;
    }
    // ID3v1 has no room for pictures.
    if let Some(cover) = &wanted.cover
        && tag.pictures().is_empty()
        && tag.tag_type() != TagType::Id3v1
    {
        tag.push_picture(
            Picture::unchecked(cover.data.clone())
                .pic_type(PictureType::CoverFront)
                .mime_type(cover.mime.clone())
                .build(),
        );
        diff.push((
            "cover",
            String::new(),
            format!("from {} ({} KB)", cover.source, cover.data.len() / 1024),
        ));
    }
    diff
}

/// "1996", "1996-04" or "1996-04-23" (maybe with a time), with a month and day that exist.
fn is_date(text: &str) -> bool {
    // A time after the date ("1996-04-23T20:00") is fine.
    let date = text.split('T').next().unwrap_or_default();
    let parts: Vec<&str> = date.split('-').collect();
    let number = |i: usize, max: u32| {
        parts
            .get(i)
            .and_then(|p| p.parse::<u32>().ok())
            .is_some_and(|n| (1..=max).contains(&n))
    };
    match parts.len() {
        1 => parts[0].len() == 4 && number(0, 9999),
        2 => number(0, 9999) && number(1, 12),
        3 => number(0, 9999) && number(1, 12) && number(2, 31),
        _ => false,
    }
}

/// The file changed under the catalog's feet: note its new size and time so
/// the next scan does not take it for a new edit by hand.
fn remember(conn: &Connection, target: &Target, cover_added: bool) -> Result<()> {
    let meta = std::fs::metadata(&target.path)?;
    let mtime = meta
        .modified()?
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    conn.execute(
        "UPDATE files SET size = ?2, mtime = ?3, scanned_at = ?4,
                has_embedded_cover = has_embedded_cover OR ?5,
                cover_width = CASE WHEN ?5 THEN NULL ELSE cover_width END,
                cover_height = CASE WHEN ?5 THEN NULL ELSE cover_height END,
                cover_bytes = CASE WHEN ?5 THEN NULL ELSE cover_bytes END
          WHERE track_id = ?1",
        params![
            target.track_id,
            meta.len() as i64,
            mtime,
            chrono::Utc::now().to_rfc3339(),
            cover_added
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broken_dates_are_not_kept() {
        assert!(is_date("1996") && is_date("1996-04") && is_date("1996-04-23"));
        assert!(!is_date("1996-96-00") && !is_date("1996-04-00") && is_date("1996-04-23T10:00"));
    }

    #[test]
    fn guests_go_in_the_title_once() {
        assert_eq!(with_featured("Numb", Some("Jay-Z")), "Numb (feat. Jay-Z)");
        assert_eq!(
            with_featured("Numb (feat. Jay-Z)", Some("Jay-Z")),
            "Numb (feat. Jay-Z)"
        );
        assert_eq!(with_featured("Numb", None), "Numb");
    }

    #[test]
    fn only_differences_are_reported() {
        let mut tag = Tag::new(lofty::tag::TagType::Id3v2);
        tag.insert_text(ItemKey::AlbumTitle, "Fever".into());
        tag.insert_text(ItemKey::TrackNumber, "03".into());
        let wanted = Wanted {
            album: "Fever".into(),
            track: Some(3),
            title: Some("Pleasure and Pain".into()),
            ..Default::default()
        };
        let diff = apply(&mut tag, &wanted);
        assert_eq!(diff.len(), 1, "{diff:?}");
        assert_eq!(diff[0].0, "title");
        assert!(apply(&mut tag, &wanted).is_empty());
    }

    #[test]
    fn stacked_tags_fold_into_the_first() {
        let dir = std::env::temp_dir().join(format!("binyl-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let tag = |body: &[u8]| {
            let mut t = b"ID3\x03\x00\x00\x00\x00\x00\x00".to_vec();
            t[9] = body.len() as u8;
            t.extend_from_slice(body);
            t
        };
        let mut bytes = tag(b"first");
        bytes.extend(tag(b"second"));
        bytes.extend_from_slice(b"audio");
        let (from, to) = (dir.join("a.mp3"), dir.join("b.mp3"));
        std::fs::write(&from, &bytes).unwrap();

        let stack = stacked_id3v2(&from).unwrap().expect("two tags");
        assert_eq!(stack.count, 2);
        copy_without(&from, &to, Some(stack)).unwrap();
        let mut expected = tag(b"first");
        expected.extend_from_slice(b"audio");
        assert_eq!(std::fs::read(&to).unwrap(), expected);
        assert!(stacked_id3v2(&to).unwrap().is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
