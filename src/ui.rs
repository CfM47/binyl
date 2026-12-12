use anyhow::{Result, bail};
use inquire::Select;
use std::fmt::Display;

/// Wipe the visible screen, leaving scrollback intact. A no-op when stdout
/// is not a terminal, where escape codes would only be noise.
pub fn clear_screen() {
    use std::io::{IsTerminal, Write};
    if std::io::stdout().is_terminal() {
        print!("\x1b[2J\x1b[1;1H");
        let _ = std::io::stdout().flush();
    }
}

/// Pad or cut to exactly `width` characters, marking a cut with an ellipsis.
pub fn fit(text: &str, width: usize) -> String {
    let count = text.chars().count();
    if count <= width {
        format!("{text:<width$}")
    } else if width <= 1 {
        text.chars().take(width).collect()
    } else {
        let kept: String = text.chars().take(width - 1).collect();
        format!("{kept}…")
    }
}

pub fn duration(ms: i64) -> String {
    let secs = ms / 1000;
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// One match goes straight through; several open a fuzzy picker.
pub fn pick<T: Display>(prompt: &str, mut options: Vec<T>) -> Result<T> {
    match options.len() {
        0 => bail!("nothing matches"),
        1 => Ok(options.remove(0)),
        _ => Ok(Select::new(prompt, options).with_page_size(20).prompt()?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_pads_and_cuts() {
        assert_eq!(fit("abc", 5), "abc  ");
        assert_eq!(fit("abcdef", 4), "abc…");
    }

    #[test]
    fn formats_duration() {
        assert_eq!(duration(366_014), "6:06");
    }
}
