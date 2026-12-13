//! Folder and file names from a template such as
//! `{artist} - {year} - {album}` or `{track:02} {title}`. A field with no
//! value takes a separator next to it along, so a song without a year gives
//! `Artist - Album`, not `Artist -  - Album`.

use anyhow::{Result, bail};

pub const FIELDS: &[&str] = &["artist", "album", "year", "type", "disc", "track", "title"];

#[derive(Default)]
pub struct Values<'a> {
    pub artist: Option<&'a str>,
    pub album: Option<&'a str>,
    pub year: Option<i64>,
    pub kind: Option<&'a str>,
    pub disc: Option<i64>,
    pub track: Option<i64>,
    pub title: Option<&'a str>,
}

enum Piece<'a> {
    Text(&'a str),
    Field { name: &'a str, width: usize },
}

fn pieces(template: &str) -> Result<Vec<Piece<'_>>> {
    let mut out = Vec::new();
    let mut rest = template;
    while !rest.is_empty() {
        match rest.find(['{', '}']) {
            None => {
                out.push(Piece::Text(rest));
                break;
            }
            Some(i) if rest[i..].starts_with('}') => bail!("a '}}' with no '{{' before it"),
            Some(i) => {
                if i > 0 {
                    out.push(Piece::Text(&rest[..i]));
                }
                let Some(end) = rest[i..].find('}') else {
                    bail!("a '{{' that is never closed");
                };
                let inner = &rest[i + 1..i + end];
                let (name, spec) = inner.split_once(':').unwrap_or((inner, ""));
                if !FIELDS.contains(&name) {
                    bail!("unknown field {{{name}}}: use {}", FIELDS.join(", "));
                }
                let width = if spec.is_empty() {
                    0
                } else if spec.starts_with('0') && spec.len() > 1 {
                    spec[1..]
                        .parse()
                        .map_err(|_| anyhow::anyhow!("bad width {spec:?} in {{{inner}}}"))?
                } else {
                    bail!("bad width {spec:?} in {{{inner}}}: write it like {{track:02}}");
                };
                out.push(Piece::Field { name, width });
                rest = &rest[i + end + 1..];
            }
        }
    }
    Ok(out)
}

pub fn check(template: &str) -> Result<()> {
    let pieces = pieces(template)?;
    if !pieces.iter().any(|p| matches!(p, Piece::Field { .. })) {
        bail!("it names no field, so every folder or file would get the same name");
    }
    Ok(())
}

/// Text made only of separators: spaces, dashes, dots, commas, underscores.
fn separator(text: &str) -> bool {
    text.chars().all(|c| " -–—_.,·|".contains(c))
}

/// The template filled in. A bad template (checked when the settings are
/// read) gives the values joined by spaces.
pub fn render(template: &str, values: &Values) -> String {
    let Ok(pieces) = pieces(template) else {
        return [values.artist, values.album, values.title]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
    };
    let mut parts: Vec<Option<String>> = pieces
        .iter()
        .map(|p| match p {
            Piece::Text(t) => Some(t.to_string()),
            Piece::Field { name, width } => {
                let number = |n: Option<i64>| n.map(|n| format!("{n:0width$}"));
                match *name {
                    "artist" => values.artist.map(str::to_string),
                    "album" => values.album.map(str::to_string),
                    "type" => values.kind.map(str::to_string),
                    "title" => values.title.map(str::to_string),
                    "year" => number(values.year),
                    "disc" => number(values.disc),
                    "track" => number(values.track),
                    _ => None,
                }
                .filter(|v| !v.trim().is_empty())
                .map(Some)
                .unwrap_or(None)
            }
        })
        .collect();
    // An empty field drops the separator after it, or else the one before.
    let fields: Vec<bool> = pieces
        .iter()
        .map(|p| matches!(p, Piece::Field { .. }))
        .collect();
    for i in 0..parts.len() {
        if !fields[i] || parts[i].is_some() {
            continue;
        }
        let after = i + 1 < parts.len() && !fields[i + 1];
        let before = i > 0 && !fields[i - 1];
        if after && parts[i + 1].as_deref().is_some_and(separator) {
            parts[i + 1] = None;
        } else if before && parts[i - 1].as_deref().is_some_and(separator) {
            parts[i - 1] = None;
        }
    }
    let text: String = parts.into_iter().flatten().collect();
    let text = text.replace("()", "").replace("[]", "");
    text.trim_matches(|c: char| " -–—_.,·|".contains(c))
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn album(artist: Option<&str>, year: Option<i64>) -> String {
        render(
            "{artist} - {year} - {album}",
            &Values {
                artist,
                year,
                album: Some("Load"),
                ..Default::default()
            },
        )
    }

    #[test]
    fn fills_and_drops_separators() {
        assert_eq!(
            album(Some("Metallica"), Some(1996)),
            "Metallica - 1996 - Load"
        );
        assert_eq!(album(Some("Metallica"), None), "Metallica - Load");
        assert_eq!(album(None, Some(1996)), "1996 - Load");
        let track = Values {
            track: Some(4),
            title: Some("Until It Sleeps"),
            ..Default::default()
        };
        assert_eq!(render("{track:02} {title}", &track), "04 Until It Sleeps");
        assert_eq!(render("{title} ({year})", &track), "Until It Sleeps");
    }

    #[test]
    fn bad_templates_are_refused() {
        assert!(check("{artist} - {albun}").is_err());
        assert!(check("{track:2}").is_err());
        assert!(check("{artist").is_err());
        assert!(check("Music").is_err());
        assert!(check("{year} {album}").is_ok());
    }
}
