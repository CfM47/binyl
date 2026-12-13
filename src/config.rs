//! Settings that save typing: where the library and the ledger live. Kept in
//! `~/.config/binyl/config.toml` (or `$BINYL_CONFIG`), set with `binyl
//! config`. Copies on other disks are not here: binyl remembers each one
//! the first time it syncs to it.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Default, Serialize, Deserialize)]
pub struct Config {
    /// The library folder, e.g. ~/Music.
    pub library: Option<PathBuf>,
    /// The folder `export` writes the ledger to, a git repository.
    pub ledger: Option<PathBuf>,
}

pub fn path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("BINYL_CONFIG") {
        return Ok(PathBuf::from(path));
    }
    let dirs = directories::ProjectDirs::from("", "", "binyl")
        .context("could not work out a config directory")?;
    Ok(dirs.config_dir().join("config.toml"))
}

pub fn load() -> Result<Config> {
    let path = path()?;
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let mut config: Config = toml::from_str(&text)
                .with_context(|| format!("could not read {}", path.display()))?;
            config.library = config.library.map(|p| expand(&p));
            config.ledger = config.ledger.map(|p| expand(&p));
            Ok(config)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(e).with_context(|| format!("could not read {}", path.display())),
    }
}

pub fn save(config: &Config) -> Result<()> {
    let path = path()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, toml::to_string(config)?)?;
    Ok(())
}

/// The folder a command was given, or the configured library.
pub fn library(given: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(path) = given {
        return Ok(path);
    }
    match load()?.library {
        Some(path) => Ok(path),
        None => {
            bail!("which folder? Name it, or set the library once: binyl config library ~/Music")
        }
    }
}

/// The ledger folder a command was given, or the configured one.
pub fn ledger(given: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(path) = given {
        return Ok(path);
    }
    match load()?.ledger {
        Some(path) => Ok(path),
        None => bail!("which folder? Name it, or set it once: binyl config ledger ~/binyl-ledger"),
    }
}

/// `binyl config`: show the settings, or set one.
pub fn run(key: Option<&str>, value: Option<&Path>) -> Result<()> {
    let mut config = load()?;
    let Some(key) = key else {
        let show = |p: &Option<PathBuf>| {
            p.as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| crate::ui::dim("(not set)"))
        };
        println!("{}", crate::ui::dim(path()?.display()));
        println!("library  {}", show(&config.library));
        println!("ledger   {}", show(&config.ledger));
        return Ok(());
    };
    let Some(value) = value else {
        bail!("give a folder: binyl config {key} <folder>");
    };
    let folder = expand(value);
    let folder = match key {
        "library" => folder
            .canonicalize()
            .with_context(|| format!("no folder {}", folder.display()))?,
        // The ledger folder may not exist yet; export creates it.
        "ledger" => std::path::absolute(&folder)?,
        other => bail!("there is no setting {other:?}: library or ledger"),
    };
    println!("{key} = {}", folder.display());
    match key {
        "library" => config.library = Some(folder),
        _ => config.ledger = Some(folder),
    }
    save(&config)
}

/// `~/x` written by hand in the file.
fn expand(path: &Path) -> PathBuf {
    match path.strip_prefix("~") {
        Ok(rest) => std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join(rest))
            .unwrap_or_else(|| path.to_path_buf()),
        Err(_) => path.to_path_buf(),
    }
}
