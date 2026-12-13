use anyhow::{Result, bail};
use console::style;
use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};
use inquire::Select;
use std::fmt::Display;
use std::io::IsTerminal;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

static VERBOSE: AtomicBool = AtomicBool::new(false);
static YES: AtomicBool = AtomicBool::new(false);
static IN_UPDATE: AtomicBool = AtomicBool::new(false);

/// Inside `binyl update`, which runs the next steps itself.
pub fn set_in_update(on: bool) {
    IN_UPDATE.store(on, Ordering::Relaxed);
}

/// Global flags, set once from the command line. Colours follow NO_COLOR
/// and whether output is a terminal.
pub fn init(verbose: bool, yes: bool) {
    VERBOSE.store(verbose, Ordering::Relaxed);
    YES.store(yes, Ordering::Relaxed);
    if std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        console::set_colors_enabled(false);
        console::set_colors_enabled_stderr(false);
    }
}

/// Show every line of detail, not the first few.
pub fn verbose() -> bool {
    VERBOSE.load(Ordering::Relaxed)
}

/// How many detail lines a list shows before "… and N more".
pub fn shown() -> usize {
    if verbose() { usize::MAX } else { 15 }
}

/// Print at most `shown()` lines, then how many were left out.
pub fn list<T: Display>(items: &[T]) {
    for item in items.iter().take(shown()) {
        println!("  {item}");
    }
    if items.len() > shown() {
        println!(
            "  {}",
            style(format!(
                "… and {} more (-v shows all)",
                items.len() - shown()
            ))
            .dim()
        );
    }
}

/// Ask before changing anything: yes with --yes, no when nobody can answer
/// (output piped, no terminal), otherwise the person decides.
pub fn confirm(question: &str) -> Result<bool> {
    if YES.load(Ordering::Relaxed) {
        return Ok(true);
    }
    if !std::io::stdin().is_terminal() {
        println!(
            "{}",
            style("Nothing changed: no terminal to ask in (pass --yes to go ahead).").yellow()
        );
        return Ok(false);
    }
    let answer = inquire::Confirm::new(question)
        .with_default(false)
        .prompt()
        .unwrap_or(false);
    if !answer {
        println!("Nothing changed.");
    }
    Ok(answer)
}

/// A bar with the time left, on stderr; nothing when stderr is not a
/// terminal, so logs and pipes stay clean.
pub fn progress(len: usize, what: &str) -> ProgressBar {
    let bar = ProgressBar::with_draw_target(Some(len as u64), target());
    bar.set_style(
        ProgressStyle::with_template(
            "{msg} {bar:30.cyan/blue} {pos}/{len} · {elapsed} elapsed, {eta} left",
        )
        .unwrap_or_else(|_| ProgressStyle::default_bar())
        .progress_chars("━╸─"),
    );
    bar.set_message(what.to_string());
    bar
}

/// A bar counting bytes, with speed and time left.
pub fn bytes_progress(total: u64, what: &str) -> ProgressBar {
    let bar = ProgressBar::with_draw_target(Some(total), target());
    bar.set_style(
        ProgressStyle::with_template(
            "{msg} {bar:30.cyan/blue} {binary_bytes}/{binary_total_bytes} · {binary_bytes_per_sec} · {eta} left",
        )
        .unwrap_or_else(|_| ProgressStyle::default_bar())
        .progress_chars("━╸─"),
    );
    bar.set_message(what.to_string());
    bar
}

/// A spinner for work of unknown length.
pub fn spinner(what: &str) -> ProgressBar {
    let bar = ProgressBar::with_draw_target(None, target());
    bar.set_style(
        ProgressStyle::with_template("{spinner} {msg} · {elapsed}")
            .unwrap_or_else(|_| ProgressStyle::default_spinner()),
    );
    bar.set_message(what.to_string());
    bar.enable_steady_tick(Duration::from_millis(120));
    bar
}

fn target() -> ProgressDrawTarget {
    if std::io::stderr().is_terminal() {
        ProgressDrawTarget::stderr()
    } else {
        ProgressDrawTarget::hidden()
    }
}

/// A section's heading.
pub fn heading(text: impl Display) -> String {
    style(text).bold().to_string()
}

/// Done, all good.
pub fn good(text: impl Display) -> String {
    style(text).green().to_string()
}

/// Needs a look.
pub fn warn(text: impl Display) -> String {
    style(text).yellow().to_string()
}

/// Failed.
pub fn bad(text: impl Display) -> String {
    style(text).red().to_string()
}

/// Secondary detail.
pub fn dim(text: impl Display) -> String {
    style(text).dim().to_string()
}

/// What to run next, closing a command's output.
pub fn next(command: &str, why: &str) {
    if IN_UPDATE.load(Ordering::Relaxed) {
        return;
    }
    println!(
        "{} {} {}",
        style("Next:").cyan().bold(),
        style(command).bold(),
        dim(why)
    );
}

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
