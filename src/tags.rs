//! Reading what an audio file says about itself. Never writes.

use anyhow::{Context, Result};
use lofty::config::{ParseOptions, ParsingMode};
use lofty::prelude::*;
use lofty::probe::Probe;
use lofty::tag::ItemKey;
use std::collections::BTreeMap;
use std::path::Path;

pub const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "ogg", "opus", "m4a", "mp4", "aac", "wav", "wma", "ape", "wv", "aiff", "aif",
];

pub fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| AUDIO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

#[derive(Debug, Default)]
pub struct FileTags {
    pub format: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub genre: Option<String>,
    pub year: Option<i64>,
    pub track_no: Option<i64>,
    pub track_total: Option<i64>,
    pub disc_no: Option<i64>,
    pub disc_total: Option<i64>,
    pub recording_mbid: Option<String>,
    pub release_mbid: Option<String>,
    pub duration_ms: i64,
    pub bitrate_kbps: Option<i64>,
    pub sample_rate: Option<i64>,
    pub channels: Option<i64>,
    pub has_embedded_cover: bool,
    /// Every text item in the primary tag, for later validation and diffing.
    pub raw: BTreeMap<String, String>,
}

/// Read with lofty; when it refuses a malformed tag (an empty TIPL frame
/// is common), fall back to ffprobe, which is far more forgiving.
pub fn read(path: &Path) -> Result<FileTags> {
    let mut tags = read_lofty(path).or_else(|lofty_err| {
        read_ffprobe(path).map_err(|e| lofty_err.context(format!("ffprobe also failed: {e:#}")))
    })?;
    for field in [
        &mut tags.title,
        &mut tags.artist,
        &mut tags.album_artist,
        &mut tags.album,
        &mut tags.genre,
    ] {
        if let Some(text) = field.as_mut()
            && let Some(fixed) = repair_mojibake(text)
        {
            *text = fixed;
        }
    }
    Ok(tags)
}

fn read_lofty(path: &Path) -> Result<FileTags> {
    // Real libraries are full of slightly broken frames (an empty TIPL, a
    // truncated comment). Keep whatever parses rather than losing the file.
    let options = ParseOptions::new().parsing_mode(ParsingMode::BestAttempt);
    // Several ID3v2 tags stacked at the start: players read the first one,
    // so read that one too, not whichever lofty settles on.
    let file = match stacked_id3v2(path)? {
        Some(stack) => {
            let bytes = std::fs::read(path)?;
            let mut first = bytes[..stack.first_end as usize].to_vec();
            first.extend_from_slice(&bytes[stack.last_end as usize..]);
            Probe::new(std::io::Cursor::new(first))
                .guess_file_type()?
                .options(options)
                .read()
        }
        None => Probe::open(path)?.options(options).read(),
    }
    .context("could not parse")?;
    let props = file.properties();
    let mut out = FileTags {
        format: extension(path),
        duration_ms: props.duration().as_millis() as i64,
        bitrate_kbps: props
            .audio_bitrate()
            .or(props.overall_bitrate())
            .map(i64::from),
        sample_rate: props.sample_rate().map(i64::from),
        channels: props.channels().map(i64::from),
        ..Default::default()
    };

    let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) else {
        return Ok(out);
    };
    out.title = clean(tag.title().as_deref());
    out.artist = clean(tag.artist().as_deref());
    out.album = clean(tag.album().as_deref());
    out.genre = clean(tag.genre().as_deref());
    out.album_artist = clean(tag.get_string(ItemKey::AlbumArtist));
    out.year = tag.date().map(|d| i64::from(d.year)).or_else(|| {
        tag.get_string(ItemKey::Year)
            .and_then(|y| y.get(..4))
            .and_then(|y| y.parse().ok())
    });
    out.track_no = tag.track().map(i64::from);
    out.track_total = tag.track_total().map(i64::from);
    out.disc_no = tag.disk().map(i64::from);
    out.disc_total = tag.disk_total().map(i64::from);
    out.recording_mbid = clean(tag.get_string(ItemKey::MusicBrainzRecordingId));
    out.release_mbid = clean(tag.get_string(ItemKey::MusicBrainzReleaseId));
    out.has_embedded_cover = !tag.pictures().is_empty();
    for item in tag.items() {
        if let Some(text) = item.value().text() {
            out.raw
                .insert(format!("{:?}", item.key()), text.to_string());
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy)]
pub struct Stack {
    /// Where the first tag ends and the last stacked one ends.
    pub first_end: u64,
    pub last_end: u64,
    pub count: usize,
}

/// ID3v2 tags back to back at the start of the file, if more than one.
/// Some rippers add a tag in front of the old one instead of replacing it.
pub fn stacked_id3v2(path: &Path) -> Result<Option<Stack>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let (mut offset, mut count, mut first_end) = (0u64, 0usize, 0u64);
    loop {
        let mut header = [0u8; 10];
        file.seek(SeekFrom::Start(offset))?;
        if file.read_exact(&mut header).is_err() || &header[..3] != b"ID3" {
            break;
        }
        let size = header[6..10]
            .iter()
            .fold(0u64, |acc, b| (acc << 7) | u64::from(b & 0x7f));
        let footer = if header[5] & 0x10 != 0 { 10 } else { 0 };
        offset += 10 + size + footer;
        count += 1;
        if count == 1 {
            first_end = offset;
        }
    }
    Ok((count > 1).then_some(Stack {
        first_end,
        last_end: offset,
        count,
    }))
}

fn read_ffprobe(path: &Path) -> Result<FileTags> {
    let output = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ])
        .arg(path)
        .output()
        .context("could not run ffprobe")?;
    anyhow::ensure!(
        output.status.success(),
        "ffprobe exited with {}",
        output.status
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let streams = json["streams"].as_array().cloned().unwrap_or_default();
    let audio = streams
        .iter()
        .find(|s| s["codec_type"] == "audio")
        .context("no audio stream")?;
    let format = &json["format"];

    let mut raw = BTreeMap::new();
    for source in [&format["tags"], &audio["tags"]] {
        if let Some(map) = source.as_object() {
            for (k, v) in map {
                if let Some(v) = v.as_str() {
                    raw.insert(k.to_lowercase(), v.to_string());
                }
            }
        }
    }
    let get = |key: &str| clean(raw.get(key).map(String::as_str));
    let number_pair = |key: &str| -> (Option<i64>, Option<i64>) {
        let Some(v) = get(key) else {
            return (None, None);
        };
        let mut parts = v.split('/');
        let n = parts.next().and_then(|p| p.trim().parse().ok());
        let total = parts.next().and_then(|p| p.trim().parse().ok());
        (n, total)
    };
    let parse_num = |v: &serde_json::Value| v.as_str().and_then(|s| s.parse::<f64>().ok());
    let (track_no, track_total) = number_pair("track");
    let (disc_no, disc_total) = number_pair("disc");

    Ok(FileTags {
        format: extension(path),
        title: get("title"),
        artist: get("artist"),
        album_artist: get("album_artist").or_else(|| get("albumartist")),
        album: get("album"),
        genre: get("genre"),
        year: get("date")
            .or_else(|| get("year"))
            .and_then(|d| d.get(..4).and_then(|y| y.parse().ok())),
        track_no,
        track_total: track_total.or_else(|| get("tracktotal").and_then(|t| t.parse().ok())),
        disc_no,
        disc_total: disc_total.or_else(|| get("disctotal").and_then(|t| t.parse().ok())),
        recording_mbid: get("musicbrainz_trackid").or_else(|| get("musicbrainz track id")),
        release_mbid: get("musicbrainz_albumid").or_else(|| get("musicbrainz album id")),
        duration_ms: parse_num(&format["duration"])
            .or_else(|| parse_num(&audio["duration"]))
            .map(|s| (s * 1000.0) as i64)
            .unwrap_or(0),
        bitrate_kbps: parse_num(&audio["bit_rate"])
            .or_else(|| parse_num(&format["bit_rate"]))
            .map(|b| (b / 1000.0).round() as i64),
        sample_rate: parse_num(&audio["sample_rate"]).map(|r| r as i64),
        channels: audio["channels"].as_i64(),
        has_embedded_cover: streams
            .iter()
            .any(|s| s["disposition"]["attached_pic"] == 1),
        raw,
    })
}

fn extension(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// Trim, and treat blank as absent: plenty of files carry a title of "   ".
fn clean(value: Option<&str>) -> Option<String> {
    value
        .map(|v| v.trim_matches(|c: char| c.is_whitespace() || c == '\0'))
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

/// "S & M Cd2" → ("S & M", Some(2)). Albums split across folders by disc
/// carry the disc in the album name; peel it off so the discs rejoin.
pub fn split_disc_marker(album: &str) -> (String, Option<i64>) {
    let trimmed = album.trim_end_matches([')', ']', ' ']);
    let lower = trimmed.to_lowercase();
    for word in ["cd", "disc", "disk"] {
        let Some(pos) = lower.rfind(word) else {
            continue;
        };
        let digits = lower[pos + word.len()..].trim_start_matches([' ', '.', '#']);
        let Ok(n) = digits.parse::<i64>() else {
            continue;
        };
        // Must be its own word: "S & M Cd2" yes, "Abcd2" no.
        let before = &trimmed[..pos];
        if !(before.is_empty() || before.ends_with([' ', '(', '[', '-', '_'])) {
            continue;
        }
        let title = before
            .trim_end_matches([' ', '(', '[', '-', '_', ','])
            .to_string();
        if title.is_empty() {
            continue;
        }
        return (title, Some(n));
    }
    (album.to_string(), None)
}

const CP1252: [(char, u8); 27] = [
    ('€', 0x80),
    ('‚', 0x82),
    ('ƒ', 0x83),
    ('„', 0x84),
    ('…', 0x85),
    ('†', 0x86),
    ('‡', 0x87),
    ('ˆ', 0x88),
    ('‰', 0x89),
    ('Š', 0x8A),
    ('‹', 0x8B),
    ('Œ', 0x8C),
    ('Ž', 0x8E),
    ('‘', 0x91),
    ('’', 0x92),
    ('“', 0x93),
    ('”', 0x94),
    ('•', 0x95),
    ('–', 0x96),
    ('—', 0x97),
    ('˜', 0x98),
    ('™', 0x99),
    ('š', 0x9A),
    ('›', 0x9B),
    ('œ', 0x9C),
    ('ž', 0x9E),
    ('Ÿ', 0x9F),
];

/// Undo "MÃ¥neskin" → "Måneskin": turn each character back into the
/// Latin-1 / Windows-1252 byte it was wrongly read from, then decode those
/// bytes as the UTF-8 they always were. `None` when the text is fine or the
/// damage cannot be undone (a "�" means the bytes are gone).
pub fn repair_mojibake(text: &str) -> Option<String> {
    if !looks_mojibake(text) || text.contains('\u{FFFD}') {
        return None;
    }
    let mut bytes = Vec::with_capacity(text.len());
    for c in text.chars() {
        if (c as u32) <= 0xFF {
            bytes.push(c as u32 as u8);
        } else if let Some((_, b)) = CP1252.iter().find(|(k, _)| *k == c) {
            bytes.push(*b);
        } else {
            return None;
        }
    }
    String::from_utf8(bytes).ok().filter(|fixed| fixed != text)
}

/// Text that was UTF-8 decoded as Latin-1 somewhere along the way: "Ãlbum",
/// "MÃ¥neskin". A capital A-tilde or A-circumflex followed by what a UTF-8
/// continuation byte becomes in Latin-1 or Windows-1252 is the tell.
pub fn looks_mojibake(text: &str) -> bool {
    const CP1252: &str = "€‚ƒ„…†‡ˆ‰Š‹ŒŽ‘’“”•–—˜™š›œžŸ";
    let continuation = |c: char| ('\u{80}'..='\u{BF}').contains(&c) || CP1252.contains(c);
    let chars: Vec<char> = text.chars().collect();
    chars
        .windows(2)
        .any(|w| matches!(w[0], 'Ã' | 'Â') && continuation(w[1]))
        || text.contains('\u{FFFD}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_mojibake() {
        assert!(looks_mojibake("MÃ¥neskin"));
        assert!(looks_mojibake("CafÃ©"));
        assert!(!looks_mojibake("Måneskin"));
        assert!(looks_mojibake("Ã‰"), "Windows-1252 flavour");
        assert!(!looks_mojibake("São Paulo"));
    }

    #[test]
    fn repairs_mojibake() {
        assert_eq!(
            repair_mojibake("Mojinos EscozÃ\u{AD}os").as_deref(),
            Some("Mojinos Escozíos")
        );
        assert_eq!(repair_mojibake("HipÃ³crita").as_deref(), Some("Hipócrita"));
        assert_eq!(repair_mojibake("someoneÂ´s").as_deref(), Some("someone´s"));
        assert_eq!(repair_mojibake("Ã‰xito").as_deref(), Some("Éxito"));
        assert_eq!(repair_mojibake("Måneskin"), None);
        assert_eq!(repair_mojibake("Hombres M\u{FFFD}s"), None);
    }

    #[test]
    fn splits_disc_markers() {
        assert_eq!(split_disc_marker("S & M Cd2"), ("S & M".into(), Some(2)));
        assert_eq!(
            split_disc_marker("Garage Inc. (CD 1)"),
            ("Garage Inc.".into(), Some(1))
        );
        assert_eq!(split_disc_marker("Live - Disc 3"), ("Live".into(), Some(3)));
        assert_eq!(split_disc_marker("Abcd2"), ("Abcd2".into(), None));
        assert_eq!(split_disc_marker("Toxicity"), ("Toxicity".into(), None));
        assert_eq!(split_disc_marker("CD2"), ("CD2".into(), None));
    }

    #[test]
    fn blank_is_none() {
        assert_eq!(clean(Some("   ")), None);
        assert_eq!(clean(Some(" Toxicity ")), Some("Toxicity".into()));
    }

    #[test]
    fn audio_extension_case_insensitive() {
        assert!(is_audio(Path::new("a/01 Song.MP3")));
        assert!(!is_audio(Path::new("a/cover.jpg")));
    }
}
