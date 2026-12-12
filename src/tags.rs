//! Reading what an audio file says about itself. Never writes.

use anyhow::{Context, Result};
use lofty::prelude::*;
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

pub fn read(path: &Path) -> Result<FileTags> {
    let file = lofty::read_from_path(path)
        .with_context(|| format!("could not read tags from {}", path.display()))?;
    let props = file.properties();
    let mut out = FileTags {
        format: format!("{:?}", file.file_type()).to_lowercase(),
        duration_ms: props.duration().as_millis() as i64,
        bitrate_kbps: props.audio_bitrate().or(props.overall_bitrate()).map(i64::from),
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
            out.raw.insert(format!("{:?}", item.key()), text.to_string());
        }
    }
    Ok(out)
}

/// Trim, and treat blank as absent: plenty of files carry a title of "   ".
fn clean(value: Option<&str>) -> Option<String> {
    value
        .map(|v| v.trim_matches(|c: char| c.is_whitespace() || c == '\0'))
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

/// Text that was UTF-8 decoded as Latin-1 somewhere along the way: "Ãlbum",
/// "MÃ¥neskin". A capital A-tilde or A-circumflex followed by what a UTF-8
/// continuation byte becomes in Latin-1 or Windows-1252 is the tell.
pub fn looks_mojibake(text: &str) -> bool {
    const CP1252: &str = "€‚ƒ„…†‡ˆ‰Š‹ŒŽ‘’“”•–—˜™š›œžŸ";
    let continuation = |c: char| ('\u{80}'..='\u{BF}').contains(&c) || CP1252.contains(c);
    let chars: Vec<char> = text.chars().collect();
    chars.windows(2).any(|w| matches!(w[0], 'Ã' | 'Â') && continuation(w[1]))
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
