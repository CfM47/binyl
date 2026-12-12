//! MusicBrainz typography, flattened to plain ASCII punctuation, so titles
//! look the same in every player and match what people type.

/// Curly quotes, Unicode hyphens and dashes, the ellipsis character and odd
/// spaces become their ASCII forms. Letters (é, å, ñ) are left alone.
pub fn punctuation(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' | '\u{2032}' | '\u{00B4}' => out.push('\''),
            '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' | '\u{2033}' => out.push('"'),
            '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2015}' | '\u{2212}' => {
                out.push('-')
            }
            '\u{2026}' => out.push_str("..."),
            '\u{00A0}' | '\u{2002}' | '\u{2003}' | '\u{2009}' | '\u{200A}' | '\u{202F}' => out.push(' '),
            '\u{200B}' | '\u{FEFF}' => {}
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flattens_musicbrainz_style() {
        assert_eq!(punctuation("Kill ’Em All"), "Kill 'Em All");
        assert_eq!(punctuation("Hardwired… to Self‐Destruct"), "Hardwired... to Self-Destruct");
        assert_eq!(punctuation("“Heroes”"), "\"Heroes\"");
        assert_eq!(punctuation("Måneskin – Zitti e buoni"), "Måneskin - Zitti e buoni");
    }
}
