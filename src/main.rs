mod ascii;
mod commands;
mod credits;
mod db;
mod matcher;
mod musicbrainz;
mod tags;
mod ui;

use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "binyl",
    version,
    about = "Terminal music library: correct metadata, full history, plain folders"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Catalog a folder in place, reading tags without touching the files
    Scan {
        /// Folder to walk
        path: PathBuf,
        /// Re-read every file, not only new or modified ones. Overwrites
        /// catalog fields with what the files say
        #[arg(long)]
        force: bool,
    },
    /// List artists, or one artist's releases
    List {
        /// Artist name or part of it
        artist: Option<String>,
    },
    /// Show one release with its tracks and files
    Show {
        #[arg(default_value = "")]
        query: String,
    },
    /// Library totals and where metadata needs work
    Stats,
    /// Find each release on MusicBrainz; good matches are taken, the rest queued
    Match {
        /// Only releases whose artist or title contains this
        #[arg(default_value = "")]
        query: String,
        /// Match again releases already matched (never ones you decided on)
        #[arg(long)]
        redo: bool,
        /// Stop after this many releases
        #[arg(long)]
        limit: Option<usize>,
        /// Requests kept in flight; the rate stays at one a second regardless
        #[arg(long, default_value_t = 4)]
        jobs: usize,
    },
    /// Take accepted matches into the catalog (files are not touched yet)
    Apply {
        #[arg(default_value = "")]
        query: String,
        /// Show what would change without saving it
        #[arg(long)]
        dry_run: bool,
    },
    /// Accept or reject the MusicBrainz matches that need a human
    Review {
        #[arg(default_value = "")]
        query: String,
        /// Also go through matches that were taken automatically
        #[arg(long)]
        all: bool,
    },
}

fn main() -> Result<()> {
    // Die quietly when piped into `head`, like every other Unix tool.
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let cli = Cli::parse();
    let db_path = db::default_path()?;
    let mut conn = db::open(&db_path)?;
    match cli.command {
        Command::Scan { path, force } => commands::scan::run(&mut conn, &path, force),
        Command::List { artist } => commands::list::run(&conn, artist.as_deref()),
        Command::Show { query } => commands::show::run(&conn, &query),
        Command::Stats => commands::stats::run(&conn),
        Command::Match { query, redo, limit, jobs } => {
            commands::match_cmd::run(&conn, &db_path, &query, redo, limit, jobs)
        }
        Command::Apply { query, dry_run } => commands::apply::run(&mut conn, &query, dry_run),
        Command::Review { query, all } => commands::review::run(&conn, &query, all),
    }
}
