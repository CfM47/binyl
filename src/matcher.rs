//! Scoring how well a MusicBrainz release explains a folder of local tracks.
//!
//! Matching whole releases rather than single tracks is what makes this
//! reliable: one title can be anything, but twelve titles with twelve
//! durations in the right order are almost never wrong.

use serde::{Deserialize, Serialize};

use crate::musicbrainz::Release;

/// At or above this, a match is taken without asking.
pub const AUTO_ACCEPT: f64 = 0.90;
/// Below this, the best candidate is kept for reference but not proposed.
pub const PROPOSE: f64 = 0.50;
/// A local track only counts as found if its pairing scores this well.
const PAIR_MIN: f64 = 0.50;

#[derive(Debug, Clone)]
pub struct LocalTrack {
    pub id: String,
    pub disc: Option<i64>,
    pub number: Option<i64>,
    pub title: Option<String>,
    pub duration_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pair {
    pub track_id: String,
    pub disc: i64,
    pub position: i64,
    pub score: f64,
}

#[derive(Debug, Clone)]
pub struct Scored {
    pub score: f64,
    pub pairs: Vec<Pair>,
    /// Local tracks no remote track explained.
    #[allow(dead_code)]
    pub unmatched: usize,
}

pub fn score(album: &str, local: &[LocalTrack], release: &Release) -> Scored {
    let remote: Vec<(i64, &crate::musicbrainz::Track)> = release
        .media
        .iter()
        .flat_map(|m| m.tracks.iter().map(move |t| (m.position, t)))
        .collect();
    if local.is_empty() || remote.is_empty() {
        return Scored {
            score: 0.0,
            pairs: vec![],
            unmatched: local.len(),
        };
    }

    // Every local × remote pairing, best first, then take greedily so each
    // side is used at most once.
    let mut candidates: Vec<(f64, usize, usize)> = Vec::with_capacity(local.len() * remote.len());
    for (li, l) in local.iter().enumerate() {
        for (ri, (disc, r)) in remote.iter().enumerate() {
            candidates.push((pair_score(l, *disc, r), li, ri));
        }
    }
    candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut used_local = vec![false; local.len()];
    let mut used_remote = vec![false; remote.len()];
    let mut pairs = Vec::new();
    for (s, li, ri) in candidates {
        if s < PAIR_MIN || used_local[li] || used_remote[ri] {
            continue;
        }
        used_local[li] = true;
        used_remote[ri] = true;
        let (disc, r) = remote[ri];
        pairs.push(Pair {
            track_id: local[li].id.clone(),
            disc,
            position: r.position,
            score: s,
        });
    }

    pair_by_length(
        local,
        &remote,
        &mut used_local,
        &mut used_remote,
        &mut pairs,
    );

    let tracks = pairs.iter().map(|p| p.score).sum::<f64>() / local.len() as f64;
    let coverage = (local.len() as f64 / remote.len() as f64).min(1.0);
    // Asides count for half: "Phantom Anthem" should prefer the plain
    // edition over "Phantom Anthem (instrumental)" when the tracks tie.
    let title = 0.5 * text_similarity(album, &release.title)
        + 0.5 * strsim::normalized_levenshtein(&normalize(album), &normalize(&release.title));
    let score = 0.70 * tracks + 0.15 * title + 0.15 * coverage;
    let unmatched = local.len() - pairs.len();
    pairs.sort_by_key(|p| (p.disc, p.position));
    Scored {
        score,
        pairs,
        unmatched,
    }
}

/// A file with the wrong title and a wrong or missing number scores too low
/// to pair, so it shows up twice: as a stranger and as a missing song. When
/// one leftover file and one leftover song are each other's only match by
/// length, they are the same recording under a bad title.
fn pair_by_length(
    local: &[LocalTrack],
    remote: &[(i64, &crate::musicbrainz::Track)],
    used_local: &mut [bool],
    used_remote: &mut [bool],
    pairs: &mut Vec<Pair>,
) {
    let fits = |li: usize, ri: usize| {
        let l = &local[li];
        let (disc, r) = remote[ri];
        let same_disc = l.disc.is_none_or(|d| d == disc || d <= 1);
        let length = r.length.or(r.recording.length);
        same_disc
            && l.duration_ms > 0
            && length.is_some_and(|ms| (ms - l.duration_ms).abs() <= SAME_LENGTH_MS)
    };
    let free_local: Vec<usize> = (0..local.len()).filter(|&i| !used_local[i]).collect();
    let free_remote: Vec<usize> = (0..remote.len()).filter(|&i| !used_remote[i]).collect();
    for &li in &free_local {
        let mut options = free_remote.iter().copied().filter(|&ri| fits(li, ri));
        let (Some(ri), None) = (options.next(), options.next()) else {
            continue;
        };
        if free_local.iter().filter(|&&other| fits(other, ri)).count() != 1 {
            continue;
        }
        used_local[li] = true;
        used_remote[ri] = true;
        let (disc, r) = remote[ri];
        pairs.push(Pair {
            track_id: local[li].id.clone(),
            disc,
            position: r.position,
            score: PAIR_MIN,
        });
    }
}

/// Lengths this close are the same recording, give or take encoder padding.
const SAME_LENGTH_MS: i64 = 3_000;

fn pair_score(local: &LocalTrack, disc: i64, remote: &crate::musicbrainz::Track) -> f64 {
    let title = local
        .title
        .as_deref()
        .map(|t| text_similarity(t, &remote.title))
        .unwrap_or(0.0);
    let length = remote.length.or(remote.recording.length);
    let duration = match length {
        Some(ms) if local.duration_ms > 0 => {
            let diff = (ms - local.duration_ms).abs() as f64 / 1000.0;
            if diff <= 3.0 {
                1.0
            } else {
                (1.0 - (diff - 3.0) / 12.0).max(0.0)
            }
        }
        _ => 0.5,
    };
    let position = match (local.disc.unwrap_or(1), local.number) {
        (d, Some(n)) if d == disc && n == remote.position => 1.0,
        _ => 0.0,
    };
    // A file titled "?" or "12" says nothing; let where it sits and how long
    // it runs decide instead.
    if local.title.as_deref().is_none_or(is_placeholder) {
        return 0.5 * duration + 0.5 * position;
    }
    0.55 * title + 0.35 * duration + 0.10 * position
}

/// Titles that are not titles: "?", "12", "Track 12", "Pista 3", "Untitled".
/// The "[untitled]" MusicBrainz uses for hidden tracks is not one: it is
/// only ever checked on the local side.
fn is_placeholder(title: &str) -> bool {
    let words = normalize(title);
    let words: Vec<&str> = words.split_whitespace().collect();
    match words.as_slice() {
        [] => true,
        // A bare track number, but not a year-like title such as "1983".
        [w] => {
            (w.len() <= 3 && w.chars().all(|c| c.is_ascii_digit()))
                || matches!(*w, "untitled" | "unknown" | "track" | "pista")
        }
        [w, n] => {
            matches!(*w, "track" | "pista" | "piste" | "titel")
                && n.chars().all(|c| c.is_ascii_digit())
        }
        _ => false,
    }
}

/// Similarity of two titles in 0..=1, forgiving the usual noise: case,
/// punctuation, a leading track number, a "(Remastered)" or "Cd1" suffix.
pub fn text_similarity(a: &str, b: &str) -> f64 {
    let (a_full, b_full) = (normalize(a), normalize(b));
    let (a_core, b_core) = (normalize(&strip_extras(a)), normalize(&strip_extras(b)));
    // "Periphery II" is "Periphery II: This Time It's Personal" without its
    // subtitle. Only when one side has none: "Part 1: X" is not "Part 1: Y".
    let head = |t: &str| normalize(&strip_extras(t.split(':').next().unwrap_or(t)));
    let heads = if a.contains(':') != b.contains(':') {
        strsim::normalized_levenshtein(&head(a), &head(b))
    } else {
        0.0
    };
    [
        strsim::normalized_levenshtein(&a_full, &b_full),
        strsim::normalized_levenshtein(&a_core, &b_core),
        heads,
    ]
    .into_iter()
    .fold(0.0, f64::max)
}

fn normalize(text: &str) -> String {
    let lowered: String = text
        .to_lowercase()
        .replace('&', " and ")
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    let words: Vec<&str> = lowered.split_whitespace().collect();
    // "01 battery" → "battery"; keep a title that is only a number.
    let skip = usize::from(words.len() > 1 && words[0].chars().all(|c| c.is_ascii_digit()));
    words[skip..].join(" ")
}

/// Drop bracketed asides and disc markers: what is left is the core title.
pub fn strip_extras(text: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    for c in text.chars() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let words: Vec<&str> = out.split_whitespace().collect();
    let disc_marker = |w: &str| {
        let w = w.to_lowercase();
        (w.starts_with("cd") || w.starts_with("disc"))
            && w.trim_start_matches(|c: char| c.is_alphabetic())
                .chars()
                .all(|c| c.is_ascii_digit())
    };
    let mut end = words.len();
    while end > 0 && (disc_marker(words[end - 1]) || words[end - 1] == "-") {
        end -= 1;
    }
    words[..end].join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::musicbrainz::{Medium, Recording, Track};

    fn remote(titles: &[(&str, i64)]) -> Release {
        Release {
            id: "r".into(),
            title: "Master of Puppets".into(),
            date: None,
            country: None,
            status: None,
            artist_credit: vec![],
            release_group: None,
            label_info: vec![],
            score: None,
            media: vec![Medium {
                position: 1,
                format: None,
                track_count: titles.len() as i64,
                tracks: titles
                    .iter()
                    .enumerate()
                    .map(|(i, (t, ms))| Track {
                        position: i as i64 + 1,
                        title: t.to_string(),
                        length: Some(*ms),
                        artist_credit: vec![],
                        recording: Recording {
                            id: format!("rec{i}"),
                            title: t.to_string(),
                            length: Some(*ms),
                        },
                    })
                    .collect(),
            }],
        }
    }

    fn local(id: &str, n: i64, title: &str, ms: i64) -> LocalTrack {
        LocalTrack {
            id: id.into(),
            disc: None,
            number: Some(n),
            title: Some(title.into()),
            duration_ms: ms,
        }
    }

    #[test]
    fn normalizes_titles() {
        assert_eq!(normalize("01 - Battery"), "battery");
        assert_eq!(normalize("1983"), "1983");
        assert_eq!(strip_extras("S & M Cd2"), "S & M");
        assert_eq!(strip_extras("Kill 'Em All (Remastered)"), "Kill 'Em All");
        assert!(text_similarity("Orion (Instrumental)", "Orion") > 0.99);
        assert!(text_similarity("Periphery II", "Periphery II: This Time It's Personal") > 0.99);
        assert!(text_similarity("Suite: Part 1", "Suite: Part 2") < 0.99);
    }

    #[test]
    fn exact_album_scores_high() {
        let r = remote(&[("Battery", 312_000), ("Master of Puppets", 515_000)]);
        let l = [
            local("a", 1, "Battery", 312_400),
            local("b", 2, "Master Of Puppets", 515_900),
        ];
        let s = score("Master of Puppets(Darkside_RG)", &l, &r);
        assert!(s.score >= AUTO_ACCEPT, "{}", s.score);
        assert_eq!(s.unmatched, 0);
        assert_eq!(s.pairs[1].track_id, "b");
    }

    #[test]
    fn plain_edition_beats_variant_with_same_tracks() {
        let mut plain = remote(&[("Battery", 312_000)]);
        plain.title = "Phantom Anthem".into();
        let mut variant = plain.clone();
        variant.title = "Phantom Anthem (instrumental)".into();
        let l = [local("a", 1, "Battery", 312_000)];
        assert!(
            score("Phantom Anthem", &l, &plain).score > score("Phantom Anthem", &l, &variant).score
        );
    }

    #[test]
    fn placeholder_titles_pair_by_position_and_length() {
        let r = remote(&[("Sick in the Head", 251_000), ("[untitled]", 81_000)]);
        let l = [
            local("a", 1, "Sick in the head", 252_000),
            local("b", 2, "12", 82_000),
        ];
        let s = score("Bringer of Blood", &l, &r);
        assert_eq!(s.unmatched, 0);
        assert!(is_placeholder("?") && is_placeholder("Track 12") && !is_placeholder("1983"));
    }

    #[test]
    fn wrong_album_scores_low() {
        let r = remote(&[("Battery", 312_000), ("Master of Puppets", 515_000)]);
        let l = [
            local("a", 1, "Aerials", 371_000),
            local("b", 2, "Chop Suey!", 210_000),
        ];
        assert!(score("Toxicity", &l, &r).score < PROPOSE);
    }

    #[test]
    fn partial_album_is_proposed_not_auto() {
        let titles: Vec<(String, i64)> = (0..12)
            .map(|i| (format!("Song number {i}"), 200_000 + i * 10_000))
            .collect();
        let refs: Vec<(&str, i64)> = titles.iter().map(|(t, l)| (t.as_str(), *l)).collect();
        let r = remote(&refs);
        let l = [local("a", 1, "Song number 0", 200_000)];
        let s = score("Master of Puppets", &l, &r);
        assert!(s.score >= PROPOSE && s.score < AUTO_ACCEPT, "{}", s.score);
    }

    #[test]
    fn mistitled_file_pairs_by_its_unique_length() {
        let r = remote(&[
            ("Right Turn", 200_000),
            ("Love Song", 245_000),
            ("Got Me Wrong", 251_000),
        ]);
        let l = [
            local("a", 1, "Right Turn", 200_000),
            local("b", 9, "Bonus Track", 245_500),
        ];
        let s = score("SAP", &l, &r);
        assert_eq!(s.unmatched, 0);
        assert_eq!(s.pairs[1].position, 2);

        // Two songs of the same length: no guessing.
        let r = remote(&[("One", 200_000), ("Two", 201_000)]);
        let l = [local("a", 9, "Bonus Track", 200_500)];
        assert_eq!(score("SAP", &l, &r).unmatched, 1);
    }
}
