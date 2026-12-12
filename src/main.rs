mod commands;
mod credits;
mod db;
mod tags;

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
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let mut conn = db::open(&db::default_path()?)?;
    match cli.command {
        Command::Scan { path } => commands::scan::run(&mut conn, &path),
    }
}
