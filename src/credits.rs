//! Splitting an artist credit like "Jay-Z feat. Linkin Park" into the main
//! artists and the featured ones.

/// Markers that introduce featured artists, lowercase, padded so they only
/// match whole words.
const FEAT_MARKERS: &[&str] = &[" feat. ", " feat ", " ft. ", " ft ", " featuring "];

#[derive(Debug, Default, PartialEq)]
pub struct Credit {
    pub main: Vec<String>,
    pub featured: Vec<String>,
}

/// Parse the artist tag, plus any "(feat. X)" hiding in the title.
///
/// Main artists are only split on `;`: an ampersand or a slash is too often
/// part of a band name ("Simon & Garfunkel", "AC/DC") to break on. The featured list is
/// split more freely, since "feat. A, B & C" is the common shape.
pub fn parse(artist: &str, title: Option<&str>) -> Credit {
    let (main_part, feat_part) = split_feat(artist);
    let mut credit = Credit {
        main: split(main_part, &[";"]),
        featured: feat_part.map(split_featured).unwrap_or_default(),
    };
    if let Some(feat) = title.and_then(title_feat) {
        for name in split_featured(feat) {
            if !credit
                .featured
                .iter()
                .any(|f| f.eq_ignore_ascii_case(&name))
            {
                credit.featured.push(name);
            }
        }
    }
    drop_featured_from_main(&mut credit);
    credit
}

/// Taggers often write "Main, Guest" in the artist field and "(feat. Guest)"
/// in the title. A comma alone is not safe to split on ("Earth, Wind & Fire"),
/// but once the guest is known to be featured it can be peeled off.
fn drop_featured_from_main(credit: &mut Credit) {
    let is_featured = |name: &str| credit.featured.iter().any(|f| f.eq_ignore_ascii_case(name));
    let main = credit
        .main
        .iter()
        .flat_map(|m| {
            let pieces: Vec<&str> = m.split(',').map(str::trim).collect();
            if pieces.len() > 1 && pieces[1..].iter().any(|p| is_featured(p)) {
                pieces
                    .into_iter()
                    .filter(|p| !p.is_empty() && !is_featured(p))
                    .map(str::to_string)
                    .collect()
            } else {
                vec![m.clone()]
            }
        })
        .collect();
    credit.main = main;
}

/// One artist in a structured credit, as MusicBrainz gives it.
#[derive(Debug, Clone, PartialEq)]
pub struct Named {
    pub name: String,
    pub sort_name: String,
    pub mbid: String,
}

/// Split a MusicBrainz artist credit at its "feat." join phrase: everyone
/// before it is a main artist, everyone after it a guest.
pub fn split_musicbrainz(credit: &[crate::musicbrainz::ArtistCredit]) -> (Vec<Named>, Vec<Named>) {
    let mut main = Vec::new();
    let mut featured = Vec::new();
    let mut guests = false;
    for c in credit {
        let named = Named {
            name: crate::ascii::punctuation(&c.name),
            sort_name: crate::ascii::punctuation(&c.artist.sort_name),
            mbid: c.artist.id.clone(),
        };
        if guests {
            featured.push(named)
        } else {
            main.push(named)
        }
        let join = format!(" {} ", c.joinphrase.trim().to_lowercase());
        if ["feat.", "feat", "ft.", "ft", "featuring", "with"]
            .iter()
            .any(|m| join.contains(&format!(" {m} ")))
        {
            guests = true;
        }
    }
    (main, featured)
}

fn split_feat(text: &str) -> (&str, Option<&str>) {
    let lower = text.to_lowercase();
    // Lowercasing can change byte lengths outside ASCII; only trust the
    // offset when it did not.
    if lower.len() != text.len() {
        return (text, None);
    }
    let padded = format!(" {lower} ");
    for marker in FEAT_MARKERS {
        if let Some(pos) = padded.find(marker) {
            // `padded` is shifted by one leading space.
            let start = pos.saturating_sub(1);
            let end = (pos + marker.len() - 1).min(text.len());
            let main = text[..start].trim();
            let feat = text[end..].trim();
            if !main.is_empty() && !feat.is_empty() {
                return (main, Some(feat));
            }
        }
    }
    (text, None)
}

/// The "X" in a title ending "(feat. X)" or "[ft. X]".
fn title_feat(title: &str) -> Option<&str> {
    let open = title.rfind(['(', '['])?;
    let inner = title[open + 1..].trim_end_matches([')', ']']).trim();
    let lower = inner.to_lowercase();
    for prefix in ["feat. ", "feat ", "ft. ", "ft ", "featuring ", "with "] {
        if lower.starts_with(prefix) && lower.len() == inner.len() {
            return Some(inner[prefix.len()..].trim());
        }
    }
    None
}

fn split_featured(text: &str) -> Vec<String> {
    split(text, &[",", ";", "/", " & ", " and "])
}

fn split(text: &str, separators: &[&str]) -> Vec<String> {
    let mut parts = vec![text.to_string()];
    for sep in separators {
        parts = parts
            .iter()
            .flat_map(|p| p.split(sep).map(str::to_string).collect::<Vec<_>>())
            .collect();
    }
    parts
        .into_iter()
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn plain_artist() {
        let c = parse("Simon & Garfunkel", Some("The Boxer"));
        assert_eq!(c.main, names(&["Simon & Garfunkel"]));
        assert!(c.featured.is_empty());
    }

    #[test]
    fn feat_in_artist() {
        let c = parse("Hollywood Undead feat. Kittie & Tech N9ne", None);
        assert_eq!(c.main, names(&["Hollywood Undead"]));
        assert_eq!(c.featured, names(&["Kittie", "Tech N9ne"]));
    }

    #[test]
    fn feat_in_title() {
        let c = parse("Hollywood Undead", Some("This Town (feat. Kittie)"));
        assert_eq!(c.featured, names(&["Kittie"]));
    }

    #[test]
    fn no_duplicate_featured() {
        let c = parse("A ft. B", Some("Song [ft. B]"));
        assert_eq!(c.featured, names(&["B"]));
    }

    #[test]
    fn guest_listed_in_artist_and_title() {
        let c = parse(
            "Måneskin, Vegas Jones",
            Some("Immortale (feat. Vegas Jones)"),
        );
        assert_eq!(c.main, names(&["Måneskin"]));
        assert_eq!(c.featured, names(&["Vegas Jones"]));
    }

    #[test]
    fn comma_band_name_kept() {
        let c = parse("Earth, Wind & Fire", Some("September"));
        assert_eq!(c.main, names(&["Earth, Wind & Fire"]));
    }

    #[test]
    fn splits_musicbrainz_credit() {
        use crate::musicbrainz::{Artist, ArtistCredit};
        let c = |name: &str, join: &str| ArtistCredit {
            name: name.into(),
            joinphrase: join.into(),
            artist: Artist {
                id: name.into(),
                name: name.into(),
                sort_name: name.into(),
            },
        };
        let (main, feat) =
            split_musicbrainz(&[c("Metallica", " & "), c("San Francisco Symphony", "")]);
        assert_eq!(main.len(), 2);
        assert!(feat.is_empty());
        let (main, feat) = split_musicbrainz(&[c("Polyphia", " feat. "), c("Mateus Asato", "")]);
        assert_eq!(main[0].name, "Polyphia");
        assert_eq!(feat[0].name, "Mateus Asato");
    }

    #[test]
    fn slash_in_band_name() {
        assert_eq!(parse("AC/DC", None).main, names(&["AC/DC"]));
    }

    #[test]
    fn several_main_artists() {
        let c = parse("Axere; Drumglass", None);
        assert_eq!(c.main, names(&["Axere", "Drumglass"]));
    }

    #[test]
    fn word_containing_marker_is_not_split() {
        let c = parse("Left Feather", None);
        assert_eq!(c.main, names(&["Left Feather"]));
    }
}
