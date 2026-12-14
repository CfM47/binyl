//! Settings, kept in `~/.config/binyl/config.toml` (or `$BINYL_CONFIG`):
//! where the library and the ledger live, and how binyl names folders,
//! judges quality, takes matches and writes tags. Every setting has a
//! default; the file holds only the ones changed, set with `binyl config`.
//! Copies on other disks are not here: binyl remembers each one the first
//! time it syncs to it.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// The library folder, e.g. ~/Music.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library: Option<PathBuf>,
    /// The folder `export` writes the ledger to, a git repository.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ledger: Option<PathBuf>,
    pub folders: Folders,
    pub names: Names,
    pub organize: Organize,
    pub quality: Quality,
    #[serde(rename = "match")]
    pub matching: Matching,
    pub musicbrainz: MusicBrainz,
    pub gaps: Gaps,
    pub write: Write,
    pub covers: Covers,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Covers {
    /// A cover narrower or shorter than this many pixels is small.
    pub min_px: i64,
    /// The size fetched from the Cover Art Archive: 250, 500, 1200 or
    /// original (can weigh megabytes, in every song of the album).
    pub size: String,
}

impl Default for Covers {
    fn default() -> Self {
        Covers {
            min_px: 500,
            size: "1200".into(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Folders {
    /// Various-artist compilations.
    pub compilations: String,
    /// Singles and lone songs: inside each artist's folder, or at the top
    /// of the library with organize.singles_together.
    pub singles: String,
    /// Songs MusicBrainz does not know.
    pub uncatalogued: String,
}

impl Default for Folders {
    fn default() -> Self {
        Folders {
            compilations: "Various Artists".into(),
            singles: "Singles".into(),
            uncatalogued: "Uncatalogued".into(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Names {
    /// An album's folder.
    pub album: String,
    /// A song's file name, without extension.
    pub track: String,
    /// A song's file name on an album of several discs.
    pub disc_track: String,
}

impl Default for Names {
    fn default() -> Self {
        Names {
            album: "{artist} - {year} - {album}".into(),
            track: "{track:02} {title}".into(),
            disc_track: "{disc}-{track:02} {title}".into(),
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Organize {
    /// Keep covers, booklets and other files with their songs instead of
    /// sending them to the bin.
    pub keep_other_files: bool,
    /// Every artist's singles in one folder at the top of the library
    /// (folders.singles, as "Artist - Title"), instead of one per artist.
    pub singles_together: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Quality {
    /// Below this bitrate a song is poor quality.
    pub min_kbps: i64,
}

impl Default for Quality {
    fn default() -> Self {
        Quality { min_kbps: 128 }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Matching {
    /// From this score on, a match is taken without review.
    pub auto_accept: f64,
}

impl Default for Matching {
    fn default() -> Self {
        Matching {
            auto_accept: crate::matcher::AUTO_ACCEPT,
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MusicBrainz {
    /// An email or address MusicBrainz can reach you at, sent with every
    /// request, as it asks of heavy users.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contact: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Gaps {
    /// Share of an artist's studio albums you must have to see the rest.
    pub share: f64,
    /// Albums from this many years back count as new.
    pub new_years: i32,
}

impl Default for Gaps {
    fn default() -> Self {
        Gaps {
            share: 0.6,
            new_years: 3,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Write {
    /// Give songs without cover art their album's front cover.
    pub covers: bool,
}

impl Default for Write {
    fn default() -> Self {
        Write { covers: true }
    }
}

pub fn path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("BINYL_CONFIG") {
        return Ok(PathBuf::from(path));
    }
    let dirs = directories::ProjectDirs::from("", "", "binyl")
        .context("could not work out a config directory")?;
    Ok(dirs.config_dir().join("config.toml"))
}

/// The settings file as written, only the keys set.
fn raw() -> Result<toml::Table> {
    let path = path()?;
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            toml::from_str(&text).with_context(|| format!("could not read {}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(toml::Table::new()),
        Err(e) => Err(e).with_context(|| format!("could not read {}", path.display())),
    }
}

fn parse(table: &toml::Table) -> Result<Config> {
    let mut config: Config = table
        .clone()
        .try_into()
        .with_context(|| format!("could not read {}", path().unwrap_or_default().display()))?;
    config.library = config.library.map(|p| expand(&p));
    config.ledger = config.ledger.map(|p| expand(&p));
    check(&config)?;
    Ok(config)
}

pub fn load() -> Result<Config> {
    parse(&raw()?)
}

static CURRENT: OnceLock<Config> = OnceLock::new();

/// The settings, read once per run. Tests always get the defaults.
pub fn get() -> &'static Config {
    CURRENT.get_or_init(|| {
        if cfg!(test) {
            Config::default()
        } else {
            load().unwrap_or_default()
        }
    })
}

/// Read the settings now, so a broken file stops the run with its reason
/// instead of silently falling back to the defaults.
pub fn init() -> Result<()> {
    let config = load()?;
    let _ = CURRENT.set(config);
    Ok(())
}

/// Save only the library and ledger, keeping every other key as written.
pub fn save(config: &Config) -> Result<()> {
    let mut table = raw()?;
    for (key, value) in [("library", &config.library), ("ledger", &config.ledger)] {
        match value {
            Some(p) => table.insert(key.into(), toml::Value::String(p.display().to_string())),
            None => table.remove(key),
        };
    }
    write_raw(&table)
}

fn write_raw(table: &toml::Table) -> Result<()> {
    let path = path()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, toml::to_string(table)?)?;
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

/// Values that parse but make no sense.
fn check(config: &Config) -> Result<()> {
    for (key, template) in [
        ("names.album", &config.names.album),
        ("names.track", &config.names.track),
        ("names.disc_track", &config.names.disc_track),
    ] {
        crate::template::check(template).with_context(|| format!("{key} = {template:?}"))?;
    }
    for (key, name) in [
        ("folders.compilations", &config.folders.compilations),
        ("folders.singles", &config.folders.singles),
        ("folders.uncatalogued", &config.folders.uncatalogued),
    ] {
        if name.trim().is_empty() || name.contains('/') || name == "." || name == ".." {
            bail!("{key} must be a plain folder name, not {name:?}");
        }
    }
    let f = &config.folders;
    if config.organize.singles_together && [&f.compilations, &f.uncatalogued].contains(&&f.singles)
    {
        bail!(
            "with organize.singles_together, folders.singles needs a folder of its own, not {:?}",
            f.singles
        );
    }
    let unit = |key: &str, v: f64| {
        if (0.0..=1.0).contains(&v) {
            Ok(())
        } else {
            Err(anyhow::anyhow!("{key} must be between 0 and 1, not {v}"))
        }
    };
    unit("match.auto_accept", config.matching.auto_accept)?;
    unit("gaps.share", config.gaps.share)?;
    if !["250", "500", "1200", "original"].contains(&config.covers.size.as_str()) {
        bail!(
            "covers.size is 250, 500, 1200 or original, not {:?}",
            config.covers.size
        );
    }
    if config.quality.min_kbps <= 0 || config.gaps.new_years < 0 || config.covers.min_px <= 0 {
        bail!("quality.min_kbps, gaps.new_years and covers.min_px must be positive");
    }
    Ok(())
}

/// `binyl config`: show every setting, or set or reset one.
pub fn run(key: Option<&str>, value: Option<&str>, unset: bool) -> Result<()> {
    let mut table = raw()?;
    let Some(key) = key else {
        return show(&table);
    };
    let parts: Vec<&str> = key.split('.').collect();
    let defaults = toml::Table::try_from(Config::default())?;
    let known = match parts.as_slice() {
        ["library"] | ["ledger"] | ["musicbrainz", "contact"] => None,
        [section, name] => match defaults.get(*section).and_then(|s| s.get(*name)) {
            Some(default) => Some(default.clone()),
            None => bail!("there is no setting {key:?}: `binyl config` lists them"),
        },
        _ => bail!("there is no setting {key:?}: `binyl config` lists them"),
    };

    if unset {
        match parts.as_slice() {
            [name] => {
                table.remove(*name);
            }
            [section, name] => {
                if let Some(toml::Value::Table(s)) = table.get_mut(*section) {
                    s.remove(*name);
                    if s.is_empty() {
                        table.remove(*section);
                    }
                }
            }
            _ => {}
        }
        parse(&table)?;
        write_raw(&table)?;
        println!("{key} is back to its default.");
        return Ok(());
    }

    let Some(text) = value else {
        bail!("give a value: binyl config {key} <value>, or --unset to reset it");
    };
    let value = match (parts.as_slice(), &known) {
        (["library"], _) => {
            let folder = expand(Path::new(text));
            toml::Value::String(
                folder
                    .canonicalize()
                    .with_context(|| format!("no folder {}", folder.display()))?
                    .display()
                    .to_string(),
            )
        }
        // The ledger folder may not exist yet; export creates it.
        (["ledger"], _) => toml::Value::String(
            std::path::absolute(expand(Path::new(text)))?
                .display()
                .to_string(),
        ),
        (_, Some(toml::Value::Boolean(_))) => match text {
            "true" | "yes" | "on" => toml::Value::Boolean(true),
            "false" | "no" | "off" => toml::Value::Boolean(false),
            _ => bail!("{key} is true or false"),
        },
        (_, Some(toml::Value::Integer(_))) => toml::Value::Integer(
            text.parse()
                .with_context(|| format!("{key} is a whole number"))?,
        ),
        (_, Some(toml::Value::Float(_))) => {
            toml::Value::Float(text.parse().with_context(|| format!("{key} is a number"))?)
        }
        _ => toml::Value::String(text.to_string()),
    };
    match parts.as_slice() {
        [name] => {
            table.insert(name.to_string(), value.clone());
        }
        [section, name] => {
            let entry = table
                .entry(section.to_string())
                .or_insert_with(|| toml::Value::Table(toml::Table::new()));
            match entry {
                toml::Value::Table(s) => {
                    s.insert(name.to_string(), value.clone());
                }
                _ => bail!("{section} in the settings file is not a section"),
            }
        }
        _ => {}
    }
    parse(&table)?;
    write_raw(&table)?;
    println!("{key} = {value}");
    if parts
        .first()
        .is_some_and(|s| *s == "folders" || *s == "names")
    {
        crate::ui::next(
            "binyl organize",
            "moves the files to the new names, asking first",
        );
    }
    Ok(())
}

/// Every setting with its value; the ones changed from the default stand out.
fn show(table: &toml::Table) -> Result<()> {
    let config = parse(table)?;
    let current = toml::Table::try_from(&config)?;
    let defaults = toml::Table::try_from(Config::default())?;
    println!("{}", crate::ui::dim(path()?.display()));
    let line = |key: String, value: Option<&toml::Value>, default: Option<&toml::Value>| {
        let text = value
            .map(|v| v.to_string())
            .unwrap_or_else(|| crate::ui::dim("(not set)"));
        let changed = value.is_some() && value != default;
        if changed {
            println!(
                "{} = {text}  {}",
                crate::ui::heading(format!("{key:<28}")),
                crate::ui::dim("(changed)")
            );
        } else {
            println!("{key:<28} = {text}");
        }
    };
    line("library".into(), current.get("library"), None);
    line("ledger".into(), current.get("ledger"), None);
    for (section, values) in &defaults {
        let toml::Value::Table(values) = values else {
            continue;
        };
        println!();
        let now = current.get(section).and_then(|v| v.as_table());
        let mut keys: Vec<&String> = values.keys().collect();
        if section == "musicbrainz" {
            keys = vec![];
            line(
                "musicbrainz.contact".into(),
                now.and_then(|t| t.get("contact")),
                None,
            );
        }
        for name in keys {
            line(
                format!("{section}.{name}"),
                now.and_then(|t| t.get(name)),
                values.get(name),
            );
        }
    }
    println!(
        "\n{}",
        crate::ui::dim(
            "Set with `binyl config <key> <value>`, reset with `binyl config <key> --unset`."
        )
    );
    Ok(())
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
