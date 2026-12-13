//! Keep copies of the library on other disks, one way: the library folder
//! is the original, each copy follows it. New and changed files are copied,
//! renamed and moved ones are moved on the copy (no 28 GB copied again after
//! `organize`), and files gone from the library go to the copy's own bin.
//! Each copy carries a snapshot of the catalog, so it can rebuild the
//! library on a new computer (`binyl restore`).

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use crate::ui;

/// binyl's own folder on a copy: marker, catalog snapshot, bin.
const OWN: &str = ".binyl";
/// FAT and exFAT keep times to two seconds.
const TIME_SLACK: i64 = 2;

/// What a copy says about itself, in `.binyl/mirror.json`.
#[derive(Serialize, Deserialize)]
struct Marker {
    id: String,
    name: String,
    /// The library folder it copies, as it was on the computer that wrote it.
    source: String,
    synced_at: String,
}

#[derive(Clone, Copy)]
struct Entry {
    size: u64,
    mtime: i64,
}

/// What to do to make `to` look like `from`.
#[derive(Default)]
struct Plan {
    copy: Vec<PathBuf>,
    update: Vec<PathBuf>,
    rename: Vec<(PathBuf, PathBuf)>,
    bin: Vec<PathBuf>,
    /// Paths a case-blind disk cannot hold side by side.
    clash: Vec<(PathBuf, PathBuf)>,
    same: usize,
    bytes: u64,
}

pub fn run(
    conn: &Connection,
    source: &Path,
    dest: &Path,
    name: Option<&str>,
    dry_run: bool,
) -> Result<()> {
    let source = source
        .canonicalize()
        .with_context(|| format!("no library folder {}", source.display()))?;
    let dest = if dest.exists() {
        dest.canonicalize()?
    } else if dry_run {
        // A first copy: everything is new.
        std::path::absolute(dest)?
    } else {
        // A mistyped disk name lands here: say which folder could not be made.
        std::fs::create_dir_all(dest).with_context(|| {
            format!(
                "could not create {}: is the disk mounted, and is the name right?",
                dest.display()
            )
        })?;
        dest.canonicalize()?
    };
    if dest.starts_with(&source) || source.starts_with(&dest) {
        bail!("the copy and the library cannot be inside one another");
    }
    let marker = read_marker(&dest)?;
    if let Some(m) = &marker
        && Path::new(&m.source) != source
    {
        println!(
            "note: this copy was made from {}; it now follows {}.",
            m.source,
            source.display()
        );
    }
    let name = name
        .map(str::to_string)
        .or_else(|| marker.as_ref().map(|m| m.name.clone()))
        .unwrap_or_else(|| default_name(&dest));
    let id = marker
        .as_ref()
        .map(|m| m.id.clone())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

    println!(
        "{}",
        ui::heading(format!(
            "\"{name}\": {} → {}",
            source.display(),
            dest.display()
        ))
    );
    let plan = {
        let wait = ui::spinner("comparing the library and the copy");
        let plan = plan(&source, &dest)?;
        wait.finish_and_clear();
        plan
    };
    show(&plan);
    let changes = plan.copy.len() + plan.update.len() + plan.rename.len() + plan.bin.len();
    if dry_run {
        println!("Nothing changed (--dry-run).");
        return Ok(());
    }
    if changes > 0 && !ui::confirm(&format!("Bring \"{name}\" up to date?"))? {
        return Ok(());
    }
    let free = free_space(&dest)?;
    if plan.bytes > free {
        bail!(
            "{} needs {} free, it has {}",
            dest.display(),
            human(plan.bytes),
            human(free)
        );
    }
    apply(&source, &dest, &plan)?;
    snapshot(conn, &dest)?;
    let now = chrono::Utc::now().to_rfc3339();
    write_marker(
        &dest,
        &Marker {
            id: id.clone(),
            name: name.clone(),
            source: source.display().to_string(),
            synced_at: now.clone(),
        },
    )?;
    let (files, bytes) = totals(&source)?;
    conn.execute(
        "INSERT INTO mirrors(id, name, path, source, synced_at, files, bytes)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(id) DO UPDATE SET name = ?2, path = ?3, source = ?4, synced_at = ?5,
                                       files = ?6, bytes = ?7",
        params![
            id,
            name,
            dest.display().to_string(),
            source.display().to_string(),
            now,
            files as i64,
            bytes as i64
        ],
    )?;
    println!(
        "{} {}",
        ui::good(format!(
            "\"{name}\" is up to date: {files} file(s), {}.",
            human(bytes)
        )),
        ui::dim(format!("Catalog snapshot in {}.", dest.join(OWN).display()))
    );
    Ok(())
}

/// Every copy binyl knows that is connected now; the others are named.
pub fn run_all(conn: &Connection, source: &Path, dry_run: bool) -> Result<()> {
    let mut stmt = conn.prepare("SELECT id, name, path FROM mirrors ORDER BY name")?;
    let mirrors: Vec<(String, String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    if mirrors.is_empty() {
        println!("No copies yet.");
        ui::next(
            "binyl sync /run/media/you/Disk/Music",
            "makes the first one on a disk",
        );
        return Ok(());
    }
    let mut first = true;
    for (id, name, path) in mirrors {
        let dest = Path::new(&path);
        match read_marker(dest) {
            Ok(Some(m)) if m.id == id => {
                if !first {
                    println!();
                }
                first = false;
                run(conn, source, dest, None, dry_run)?;
            }
            _ => println!(
                "{}",
                ui::dim(format!("\"{name}\" is not connected ({path})."))
            ),
        }
    }
    Ok(())
}

/// Rebuild the library on a new computer from a copy: the music into
/// `root`, the catalog from the copy's snapshot, its paths moved to `root`.
pub fn restore(
    conn: Connection,
    db_path: &Path,
    copy: &Path,
    root: &Path,
    dry_run: bool,
) -> Result<()> {
    let copy = copy
        .canonicalize()
        .with_context(|| format!("no copy at {}", copy.display()))?;
    let Some(marker) = read_marker(&copy)? else {
        bail!(
            "{} is not a binyl copy (no {OWN}/mirror.json)",
            copy.display()
        );
    };
    let songs: i64 = conn.query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0))?;
    if songs > 0 {
        bail!(
            "there is already a catalog with {songs} song(s) at {}: move it away first",
            db_path.display()
        );
    }
    let snapshot = copy.join(OWN).join("catalog.db");
    if !snapshot.exists() {
        bail!("the copy has no catalog snapshot");
    }
    std::fs::create_dir_all(root)?;
    let root = root.canonicalize()?;
    println!(
        "\"{}\", synced {}, made from {}.",
        marker.name, marker.synced_at, marker.source
    );
    let plan = plan(&copy, &root)?;
    show(&plan);
    if dry_run {
        println!("Nothing changed (--dry-run).");
        return Ok(());
    }
    if !ui::confirm(&format!(
        "Copy the music into {} and install this catalog?",
        root.display()
    ))? {
        return Ok(());
    }
    if plan.bytes > free_space(&root)? {
        bail!("{} has not enough free space", root.display());
    }
    apply(&copy, &root, &plan)?;

    drop(conn);
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", db_path.display()));
    }
    if let Some(dir) = db_path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::copy(&snapshot, db_path)?;
    let conn = crate::db::open(db_path)?;
    let moved = move_prefix(&conn, &PathBuf::from(&marker.source), &root)?;
    println!(
        "\nCatalog restored to {}, {moved} file path(s) now under {}.",
        db_path.display(),
        root.display()
    );
    println!(
        "Run `binyl scan {}` to check it: songs that lived outside the library folder show as gone.",
        root.display()
    );
    Ok(())
}

/// Every path the catalog keeps under `from`, now under `to`: songs,
/// album folders and the source of each copy. Returns the songs moved.
pub fn move_prefix(conn: &Connection, from: &Path, to: &Path) -> Result<usize> {
    let (from, to) = (from.display().to_string(), to.display().to_string());
    let moved = conn.execute(
        "UPDATE files SET path = ?2 || substr(path, length(?1) + 1)
          WHERE substr(path, 1, length(?1) + 1) = ?1 || '/'",
        params![from, to],
    )?;
    conn.execute(
        "UPDATE releases SET folder = ?2 || substr(folder, length(?1) + 1)
          WHERE folder = ?1 OR substr(folder, 1, length(?1) + 1) = ?1 || '/'",
        params![from, to],
    )?;
    conn.execute(
        "UPDATE mirrors SET source = ?2 || substr(source, length(?1) + 1)
          WHERE source = ?1 OR substr(source, 1, length(?1) + 1) = ?1 || '/'",
        params![from, to],
    )?;
    Ok(moved)
}

fn plan(from: &Path, to: &Path) -> Result<Plan> {
    let src = listing(from)?;
    let dst = listing(to)?;
    let mut plan = Plan::default();
    let mut fresh = Vec::new();
    for (rel, s) in &src {
        match dst.get(rel) {
            Some(d) if d.size == s.size && (d.mtime - s.mtime).abs() <= TIME_SLACK => {
                plan.same += 1
            }
            Some(_) => {
                plan.bytes += s.size;
                plan.update.push(rel.clone());
            }
            None => fresh.push(rel.clone()),
        }
    }
    // A file only on the copy with the size and time of one only in the
    // library is that file renamed or moved: move it there too.
    let mut leftovers: HashMap<u64, Vec<&PathBuf>> = HashMap::new();
    for (rel, d) in &dst {
        if !src.contains_key(rel) {
            leftovers.entry(d.size).or_default().push(rel);
        }
    }
    let mut taken: HashSet<&PathBuf> = HashSet::new();
    for rel in fresh {
        let s = src[&rel];
        let candidates: Vec<&&PathBuf> = leftovers
            .get(&s.size)
            .map(|v| {
                v.iter()
                    .filter(|o| {
                        !taken.contains(**o) && (dst[**o].mtime - s.mtime).abs() <= TIME_SLACK
                    })
                    .collect()
            })
            .unwrap_or_default();
        if let [only] = candidates.as_slice() {
            taken.insert(only);
            plan.rename.push(((**only).clone(), rel));
        } else {
            plan.bytes += s.size;
            plan.copy.push(rel);
        }
    }
    for rels in leftovers.values() {
        for rel in rels {
            if !taken.contains(*rel) {
                plan.bin.push((*rel).clone());
            }
        }
    }
    plan.bin.sort();
    plan.rename.sort();
    // Two names that differ only in case are one file on FAT, exFAT, NTFS.
    let mut lower: BTreeMap<String, &PathBuf> = BTreeMap::new();
    for rel in src.keys() {
        let key = rel.to_string_lossy().to_lowercase();
        if let Some(first) = lower.get(&key) {
            plan.clash.push(((*first).clone(), rel.clone()));
        } else {
            lower.insert(key, rel);
        }
    }
    Ok(plan)
}

fn show(plan: &Plan) {
    let section = |title: &str, items: Vec<String>| {
        if items.is_empty() {
            return;
        }
        println!("\n{}", ui::heading(format!("{title} ({}):", items.len())));
        ui::list(&items);
    };
    let text = |p: &PathBuf| p.display().to_string();
    section("New", plan.copy.iter().map(text).collect());
    section("Changed", plan.update.iter().map(text).collect());
    section(
        "Moved or renamed",
        plan.rename
            .iter()
            .map(|(a, b)| format!("{} → {}", a.display(), b.display()))
            .collect(),
    );
    section(
        "Gone, to the copy's bin",
        plan.bin.iter().map(text).collect(),
    );
    section(
        "Names that differ only in case (one of each pair is lost on a Windows-formatted disk)",
        plan.clash
            .iter()
            .map(|(a, b)| format!("{} / {}", a.display(), b.display()))
            .collect(),
    );
    println!(
        "\n{} new, {} changed, {} moved, {} gone, {} unchanged; {} to copy.",
        plan.copy.len(),
        plan.update.len(),
        plan.rename.len(),
        plan.bin.len(),
        plan.same,
        human(plan.bytes)
    );
}

fn apply(from: &Path, to: &Path, plan: &Plan) -> Result<()> {
    let own = to.join(OWN);
    // Moves go through a holding folder, so a chain or swap of names never
    // has one file land on another.
    let hold = own.join("moving");
    std::fs::create_dir_all(&hold)?;
    for (i, (old, _)) in plan.rename.iter().enumerate() {
        std::fs::rename(to.join(old), hold.join(i.to_string()))
            .with_context(|| format!("could not move {}", old.display()))?;
    }
    let bin = own
        .join("bin")
        .join(chrono::Local::now().format("%Y-%m-%d %H%M%S").to_string());
    for rel in &plan.bin {
        let target = bin.join(rel);
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::rename(to.join(rel), &target)
            .with_context(|| format!("could not put {} in the bin", rel.display()))?;
    }
    for (i, (_, new)) in plan.rename.iter().enumerate() {
        let target = to.join(new);
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::rename(hold.join(i.to_string()), &target)
            .with_context(|| format!("could not move to {}", new.display()))?;
    }
    let _ = std::fs::remove_dir(&hold);
    let bar = ui::bytes_progress(plan.bytes, "copying");
    for rel in plan.copy.iter().chain(&plan.update) {
        copy_file(&from.join(rel), &to.join(rel))?;
        bar.inc(
            std::fs::metadata(to.join(rel))
                .map(|m| m.len())
                .unwrap_or(0),
        );
    }
    bar.finish_and_clear();
    remove_empty_dirs(to)?;
    Ok(())
}

/// Copy through a partial file renamed into place, keeping the time, so an
/// interrupted run leaves no half file under the real name.
fn copy_file(from: &Path, to: &Path) -> Result<()> {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let name = to.file_name().unwrap_or_default().to_string_lossy();
    let part = to.with_file_name(format!(".binyl-part-{name}"));
    let result = (|| {
        std::fs::copy(from, &part)?;
        let modified = std::fs::metadata(from)?.modified()?;
        let file = std::fs::OpenOptions::new().write(true).open(&part)?;
        file.set_modified(modified)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&part, to)?;
        Ok::<_, std::io::Error>(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result.with_context(|| format!("could not copy {}", from.display()))
}

/// Every file under `root` but binyl's own folder and partial copies,
/// relative to it.
fn listing(root: &Path) -> Result<BTreeMap<PathBuf, Entry>> {
    let mut out = BTreeMap::new();
    if !root.exists() {
        return Ok(out);
    }
    let walker = walkdir::WalkDir::new(root)
        .into_iter()
        .filter_entry(|e| e.depth() != 1 || e.file_name() != OWN);
    for entry in walker {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy();
        if name.starts_with(".binyl-part-") || name.starts_with(".binyl-tmp-") {
            continue;
        }
        let meta = entry.metadata()?;
        let mtime = meta
            .modified()?
            .duration_since(UNIX_EPOCH)
            .unwrap_or(Duration::ZERO)
            .as_secs() as i64;
        let rel = entry.path().strip_prefix(root)?.to_path_buf();
        out.insert(
            rel,
            Entry {
                size: meta.len(),
                mtime,
            },
        );
    }
    Ok(out)
}

fn remove_empty_dirs(root: &Path) -> Result<()> {
    let mut dirs: Vec<PathBuf> = walkdir::WalkDir::new(root)
        .min_depth(1)
        .into_iter()
        .filter_entry(|e| e.depth() != 1 || e.file_name() != OWN)
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_dir())
        .map(|e| e.into_path())
        .collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for dir in dirs {
        let _ = std::fs::remove_dir(dir);
    }
    Ok(())
}

/// A consistent copy of the catalog, written beside the music.
fn snapshot(conn: &Connection, dest: &Path) -> Result<()> {
    let own = dest.join(OWN);
    std::fs::create_dir_all(&own)?;
    let part = own.join("catalog.db.part");
    let _ = std::fs::remove_file(&part);
    conn.execute("VACUUM INTO ?1", [part.to_string_lossy()])?;
    std::fs::rename(&part, own.join("catalog.db"))?;
    Ok(())
}

fn read_marker(dest: &Path) -> Result<Option<Marker>> {
    let path = dest.join(OWN).join("mirror.json");
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            Ok(Some(serde_json::from_str(&text).with_context(|| {
                format!("unreadable {}", path.display())
            })?))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn write_marker(dest: &Path, marker: &Marker) -> Result<()> {
    let own = dest.join(OWN);
    std::fs::create_dir_all(&own)?;
    std::fs::write(
        own.join("mirror.json"),
        serde_json::to_string_pretty(marker)?,
    )?;
    Ok(())
}

/// The disk's name, as its mount folder says: /run/media/me/Toshiba/Musica
/// is "Toshiba".
fn default_name(dest: &Path) -> String {
    dest.parent()
        .and_then(|p| p.file_name())
        .or_else(|| dest.file_name())
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "copy".into())
}

fn totals(root: &Path) -> Result<(usize, u64)> {
    let list = listing(root)?;
    Ok((list.len(), list.values().map(|e| e.size).sum()))
}

fn free_space(path: &Path) -> Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: c is a valid NUL-terminated path and stat a valid out pointer.
    if unsafe { libc::statvfs(c.as_ptr(), &mut stat) } != 0 {
        bail!("could not read free space of {}", path.display());
    }
    Ok(stat.f_bavail as u64 * stat.f_frsize as u64)
}

pub fn human(bytes: u64) -> String {
    let gib = bytes as f64 / (1u64 << 30) as f64;
    if gib >= 1.0 {
        format!("{gib:.1} GiB")
    } else if bytes >= 1 << 20 {
        format!("{:.0} MiB", bytes as f64 / (1u64 << 20) as f64)
    } else {
        format!("{:.0} KiB", bytes as f64 / 1024.0)
    }
}

/// When each copy was last brought up to date, for `stats`.
pub fn mirrors(conn: &Connection) -> Result<Vec<(String, String, String)>> {
    let mut stmt = conn.prepare("SELECT name, path, synced_at FROM mirrors ORDER BY name")?;
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(root: &Path, files: &[(&str, &str)]) {
        for (rel, body) in files {
            let p = root.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        }
    }

    #[test]
    fn a_copy_follows_moves_changes_and_deletions() {
        let base = std::env::temp_dir().join(format!("binyl-sync-{}", uuid::Uuid::new_v4()));
        let (lib, copy) = (base.join("lib"), base.join("copy"));
        tree(
            &lib,
            &[
                ("A/a.mp3", "aaaa"),
                ("A/b.mp3", "bbbbbb"),
                ("B/c.mp3", "cc"),
            ],
        );
        let first = plan(&lib, &copy).unwrap();
        assert_eq!(first.copy.len(), 3);
        apply(&lib, &copy, &first).unwrap();
        assert_eq!(plan(&lib, &copy).unwrap().same, 3);

        // organize renames, a song is deleted, one is rewritten.
        std::fs::create_dir_all(lib.join("A/Album")).unwrap();
        std::fs::rename(lib.join("A/a.mp3"), lib.join("A/Album/01 a.mp3")).unwrap();
        std::fs::remove_file(lib.join("B/c.mp3")).unwrap();
        std::fs::write(lib.join("A/b.mp3"), "bbbbbbbb").unwrap();
        let second = plan(&lib, &copy).unwrap();
        assert_eq!(second.rename.len(), 1);
        assert_eq!(second.bin, vec![PathBuf::from("B/c.mp3")]);
        assert_eq!(second.update, vec![PathBuf::from("A/b.mp3")]);
        assert!(second.copy.is_empty());
        apply(&lib, &copy, &second).unwrap();

        let third = plan(&lib, &copy).unwrap();
        assert_eq!(third.same, 2);
        assert!(third.copy.is_empty() && third.rename.is_empty() && third.bin.is_empty());
        assert!(!copy.join("B").exists());
        assert!(copy.join(OWN).join("bin").exists());
        std::fs::remove_dir_all(base).unwrap();
    }
}
