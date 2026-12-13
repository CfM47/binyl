mod ascii;
mod commands;
mod config;
mod covers;
mod credits;
mod db;
mod matcher;
mod musicbrainz;
mod tags;
mod template;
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
    /// Show every line of detail, not the first few
    #[arg(short, long, global = true)]
    verbose: bool,
    /// Go ahead without asking
    #[arg(short, long, global = true)]
    yes: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Every step after adding or changing music: scan, match, review, apply,
    /// write, organize, export and sync, asking before each change
    Update,
    /// Show every setting, or set or reset one (e.g. folders.singles)
    Config {
        /// The setting, as `binyl config` lists it
        key: Option<String>,
        /// Its new value
        value: Option<String>,
        /// Put the setting back to its default
        #[arg(long)]
        unset: bool,
    },
    /// Catalog a folder in place, reading tags without touching the files
    Scan {
        /// Folder to walk; the configured library if omitted
        path: Option<PathBuf>,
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
        /// Take this MusicBrainz release or album (id or page address) for
        /// the one release QUERY picks out, as if accepted in review
        #[arg(long)]
        release: Option<String>,
    },
    /// Write a checklist of what to tidy by hand, folder by folder
    Issues {
        /// Markdown file to write; omit to print
        #[arg(long, short)]
        output: Option<PathBuf>,
    },
    /// Take accepted matches into the catalog (files are not touched yet)
    Apply {
        #[arg(default_value = "")]
        query: String,
        /// Show what would change without saving it
        #[arg(long)]
        dry_run: bool,
    },
    /// Write the catalog's metadata into the files' tags (run `apply` first)
    Write {
        #[arg(default_value = "")]
        query: String,
        /// Show what would change in each file without saving it
        #[arg(long)]
        dry_run: bool,
    },
    /// Move identified songs into Artist/Artist - Year - Album folders
    Organize {
        /// Library folder to organise into; the configured library if omitted
        root: Option<PathBuf>,
        /// Only songs whose path or new place contains all these words
        #[arg(long, default_value = "")]
        only: String,
        /// Show every move without making it
        #[arg(long)]
        dry_run: bool,
    },
    /// Album covers that are missing, small, mixed or not square; with
    /// --update, better ones from the Cover Art Archive
    Covers {
        /// Only albums whose artist, title or folder contains this
        #[arg(default_value = "")]
        query: String,
        /// Look for better covers and put them in the songs, asking first
        #[arg(long)]
        update: bool,
        /// With --update: every album, not only those with a problem
        #[arg(long)]
        all: bool,
        /// With --update: take the archive's cover even when it is not
        /// bigger, for covers that are the wrong picture
        #[arg(long)]
        force: bool,
        /// Put this image (a file or an address) in the album QUERY picks out
        #[arg(long)]
        from: Option<String>,
    },
    /// Studio albums to look for, by artists whose albums you mostly have
    Gaps {
        /// Share of an artist's studio albums you must have, 0 to 1
        /// [default: gaps.share, 0.6]
        #[arg(long)]
        share: Option<f64>,
        /// Mark albums from this year on as new [default: gaps.new_years
        /// back, 3]
        #[arg(long)]
        since: Option<i32>,
        /// Albums you have mostly below this many kbps are listed to find
        /// again [default: quality.min_kbps, 128]
        #[arg(long)]
        low: Option<i64>,
    },
    /// Bring copies of the library on other disks up to date, one way
    ///
    /// `binyl sync` updates every known copy that is connected;
    /// `binyl sync DEST` one copy (made if new); `binyl sync SOURCE DEST`
    /// names the library too.
    Sync {
        /// [SOURCE] DEST, e.g. /run/media/you/Disk/Music
        #[arg(num_args = 0..=2)]
        folders: Vec<PathBuf>,
        /// What to call this copy; defaults to the disk's name
        #[arg(long)]
        name: Option<String>,
        /// Show what would change without changing it
        #[arg(long)]
        dry_run: bool,
    },
    /// Rebuild the library and catalog on a new computer from a copy
    Restore {
        /// The copy, e.g. /run/media/you/Disk/Musica
        copy: PathBuf,
        /// Where the library goes, e.g. ~/Music/Musica
        root: PathBuf,
        /// Show what would be copied without copying it
        #[arg(long)]
        dry_run: bool,
    },
    /// The library folder moved: point the catalog at its new place
    Relocate {
        /// Where the music was, e.g. ~/Music/Musica
        from: PathBuf,
        /// Where it is now, e.g. /data/Musica
        to: PathBuf,
        /// Check how many songs are found there without changing anything
        #[arg(long)]
        dry_run: bool,
    },
    /// Write the catalog's history and decisions as ledger.tsv, to keep in git
    Export {
        /// Folder to write into; the configured ledger if omitted
        dir: Option<PathBuf>,
        /// Also commit it, if the folder is a git repository
        #[arg(long)]
        commit: bool,
    },
    /// Rebuild the catalog from an export, into an empty catalog
    Import {
        /// The export folder, or its ledger.tsv
        dir: PathBuf,
        /// Library folder to read the songs from, if not where the ledger says
        #[arg(long)]
        library: Option<PathBuf>,
    },
    /// Forget the matches of some releases, even accepted and applied ones
    Unmatch {
        /// Releases whose artist or title contains this
        query: String,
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
    ui::init(cli.verbose, cli.yes);
    config::init()?;
    let db_path = db::default_path()?;
    let mut conn = db::open(&db_path)?;
    match cli.command {
        Command::Update => commands::update::run(&mut conn, &db_path),
        Command::Config { key, value, unset } => {
            config::run(key.as_deref(), value.as_deref(), unset)
        }
        Command::Scan { path, force } => {
            commands::scan::run(&mut conn, &config::library(path)?, force)?;
            commands::scan::suggest(&conn)
        }
        Command::List { artist } => commands::list::run(&conn, artist.as_deref()),
        Command::Show { query } => commands::show::run(&conn, &query),
        Command::Stats => commands::stats::run(&conn),
        Command::Match {
            query,
            redo,
            limit,
            jobs,
            release,
        } => match release {
            Some(release) => commands::match_cmd::pin(&conn, &query, &release),
            None => commands::match_cmd::run(&conn, &db_path, &query, redo, limit, jobs),
        },
        Command::Issues { output } => commands::issues::run(&conn, output.as_deref()),
        Command::Apply { query, dry_run } => commands::apply::run(&mut conn, &query, dry_run),
        Command::Write { query, dry_run } => commands::write::run(&conn, &query, dry_run),
        Command::Organize {
            root,
            only,
            dry_run,
        } => commands::organize::run(&conn, &config::library(root)?, &only, dry_run),
        Command::Covers {
            query,
            update,
            all,
            force,
            from,
        } => commands::covers::run(&conn, &query, update, all, force, from.as_deref()),
        Command::Gaps { share, since, low } => {
            let settings = config::get();
            let year: i32 = chrono::Datelike::year(&chrono::Local::now());
            commands::gaps::run(
                &conn,
                share.unwrap_or(settings.gaps.share),
                since.unwrap_or(year - settings.gaps.new_years),
                low.unwrap_or(settings.quality.min_kbps),
            )
        }
        Command::Sync {
            mut folders,
            name,
            dry_run,
        } => {
            let dest = folders.pop();
            let source = config::library(folders.pop())?;
            match dest {
                Some(dest) => commands::sync::run(&conn, &source, &dest, name.as_deref(), dry_run),
                None => commands::sync::run_all(&conn, &source, dry_run),
            }
        }
        Command::Restore {
            copy,
            root,
            dry_run,
        } => commands::sync::restore(conn, &db_path, &copy, &root, dry_run),
        Command::Relocate { from, to, dry_run } => {
            commands::relocate::run(&mut conn, &from, &to, dry_run)
        }
        Command::Export { dir, commit } => {
            commands::export::run(&conn, &config::ledger(dir)?, commit)
        }
        Command::Import { dir, library } => {
            commands::export::import(&mut conn, &dir, library.as_deref())
        }
        Command::Unmatch { query } => commands::unmatch::run(&mut conn, &query),
        Command::Review { query, all } => commands::review::run(&conn, &query, all),
    }
}
