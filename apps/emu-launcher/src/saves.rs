//! One shared save folder for every larp build and translation layer: larp's
//! standard data folder, `%LOCALAPPDATA%\larp\data`. The launch always points
//! larp at it (`LARP_DATA_DIR`), so switching between a package install, a
//! source build or another runner keeps the same progress.
//!
//! This module holds what keeps that safe: the one-time "merge newest" of an
//! earlier package install's own data folder, backups (before a switch of
//! runner and on demand) and the runner's identity. No drawing here.
//!
//! larp's data layout: `<data root>\<TITLEID>\{saves\…, settings.ini,
//! storage\…, crashes.log, temp\…}`, and `<data root>\00000000\` (the same
//! shape, system). Only `saves\` decides which copy is newer.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::larp_release as release;
use crate::settings::{self, Settings};

/// How many backups are kept in `<base>\backups`.
pub const BACKUPS_KEEP: usize = 10;

// ---------------------------------------------------------------------------
// Which copy is newer.

/// The newest modification time of any file under `dir`, or `None` when there
/// is no file.
pub fn newest_file_time(dir: &Path) -> Option<SystemTime> {
    let mut newest: Option<SystemTime> = None;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return None;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let time = if kind.is_dir() {
            newest_file_time(&entry.path())
        } else {
            entry.metadata().and_then(|meta| meta.modified()).ok()
        };
        newest = match (newest, time) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
    }
    newest
}

/// The newest file under any `*\saves\` of a data root (`<root>\<TITLEID>\saves`,
/// in any case of the name), or `None` when there is none.
pub fn newest_save_time(root: &Path) -> Option<SystemTime> {
    let mut newest: Option<SystemTime> = None;
    for title in std::fs::read_dir(root).ok()?.flatten() {
        if !title.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let Ok(inner) = std::fs::read_dir(title.path()) else {
            continue;
        };
        for child in inner.flatten() {
            let is_saves = child
                .file_name()
                .to_string_lossy()
                .eq_ignore_ascii_case("saves")
                && child.file_type().is_ok_and(|kind| kind.is_dir());
            if is_saves {
                newest = match (newest, newest_file_time(&child.path())) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
            }
        }
    }
    newest
}

// ---------------------------------------------------------------------------
// Backups.

/// The local time as `YYYYMMDD-HHMMSS`.
pub fn local_stamp() -> String {
    // SAFETY: `GetLocalTime` only fills in and returns a `SYSTEMTIME`.
    let now = unsafe { GetLocalTime() };
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond
    )
}

/// A runner's identity as a file-name part: letters, digits, `.`, `-`, `_`;
/// anything else becomes `-`, runs of `-` collapse, at most 40 characters.
pub fn short_tag(identity: &str) -> String {
    let mut out = String::new();
    for c in identity.chars() {
        let c = if c.is_ascii_alphanumeric() || matches!(c, '.' | '_') {
            c
        } else {
            '-'
        };
        if c == '-' && out.ends_with('-') {
            continue;
        }
        out.push(c);
    }
    let out: String = out.trim_matches('-').chars().take(40).collect();
    if out.is_empty() {
        "runner".to_string()
    } else {
        out
    }
}

/// `saves-<stamp>-before-<tag>.zip`.
pub fn backup_name(stamp: &str, tag: &str) -> String {
    format!("saves-{stamp}-before-{}.zip", short_tag(tag))
}

/// Whether a path inside the data root is left out of a backup: a `temp`
/// folder (crash dumps, telemetry cache) and `.dmp` files.
fn left_out(relative: &Path, is_dir: bool) -> bool {
    let name = relative
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if is_dir {
        name == "temp"
    } else {
        name.ends_with(".dmp")
    }
}

/// The files a backup of `root` holds, as `(path, name in the zip)`.
fn backup_files(root: &Path) -> Vec<(PathBuf, String)> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(PathBuf, String)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let relative = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
            if left_out(&relative, kind.is_dir()) {
                continue;
            }
            if kind.is_dir() {
                walk(root, &path, out);
            } else {
                let name = relative
                    .components()
                    .map(|part| part.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.push((path, name));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

/// Zips the data root (everything except `temp\` folders and `.dmp` files) to
/// `<backups>\saves-<stamp>-before-<tag>.zip` (through a `.part` file), then
/// keeps the newest [`BACKUPS_KEEP`] backups. `Ok(None)` when there is
/// nothing to back up.
pub fn backup_saves(
    root: &Path,
    backups: &Path,
    tag: &str,
    stamp: &str,
) -> Result<Option<PathBuf>, String> {
    let files = backup_files(root);
    if files.is_empty() {
        return Ok(None);
    }
    std::fs::create_dir_all(backups).map_err(|error| format!("{}: {error}", backups.display()))?;
    let target = backups.join(backup_name(stamp, tag));
    let part = backups.join(format!("{}.part", backup_name(stamp, tag)));
    let written = (|| -> Result<(), String> {
        let file = File::create(&part).map_err(|e| format!("{}: {e}", part.display()))?;
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (path, name) in &files {
            let mut source =
                File::open(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
            zip.start_file(name.as_str(), options)
                .map_err(|e| format!("writing the backup: {e}"))?;
            let mut buffer = vec![0u8; 256 * 1024];
            loop {
                let read = source
                    .read(&mut buffer)
                    .map_err(|e| format!("reading {}: {e}", path.display()))?;
                if read == 0 {
                    break;
                }
                zip.write_all(&buffer[..read])
                    .map_err(|e| format!("writing the backup: {e}"))?;
            }
        }
        zip.finish()
            .map_err(|e| format!("finishing the backup: {e}"))?
            .sync_all()
            .map_err(|e| format!("finishing the backup: {e}"))
    })();
    if let Err(error) = written {
        let _ = std::fs::remove_file(&part);
        return Err(error);
    }
    let _ = std::fs::remove_file(&target);
    std::fs::rename(&part, &target).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        format!("{}: {e}", target.display())
    })?;
    prune_backups(backups, BACKUPS_KEEP);
    Ok(Some(target))
}

/// Deletes all but the newest `keep` `saves-*.zip` backups (the stamp in the
/// name orders them).
pub fn prune_backups(dir: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut names: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            (name.starts_with("saves-") && name.ends_with(".zip")).then(|| (name, entry.path()))
        })
        .collect();
    names.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, path) in names.into_iter().skip(keep) {
        let _ = std::fs::remove_file(path);
    }
}

// ---------------------------------------------------------------------------
// The runner.

/// The short commit a git clone is at, from its `.git` folder.
fn git_head_short(repo: &Path) -> Option<String> {
    let git = repo.join(".git");
    let head = std::fs::read_to_string(git.join("HEAD")).ok()?;
    let head = head.trim();
    let hash = match head.strip_prefix("ref: ") {
        None => head.to_string(),
        Some(reference) => {
            let reference = reference.trim();
            match std::fs::read_to_string(git.join(reference)) {
                Ok(text) => text.trim().to_string(),
                Err(_) => std::fs::read_to_string(git.join("packed-refs"))
                    .ok()?
                    .lines()
                    .find_map(|line| {
                        let (hash, name) = line.split_once(' ')?;
                        (name.trim() == reference).then(|| hash.to_string())
                    })?,
            }
        }
    };
    (hash.len() >= 7 && hash.chars().all(|c| c.is_ascii_hexdigit())).then(|| hash[..7].to_string())
}

/// What larp the next launch runs, as text: "larp v1.1.2-amd AMD package" for
/// a release install, "larp source <commit>" for a clone's build, else
/// "larp <path of larp.exe>".
pub fn runner_identity(settings: &Settings) -> String {
    let Some(exe) = settings.resolved_larp_exe() else {
        return "larp".to_string();
    };
    if let Some(root) = release::package_root(&exe) {
        return match release::read_installed(&root) {
            Some(installed) => {
                format!("larp {} {} package", installed.tag, installed.build.label())
            }
            None => "larp package".to_string(),
        };
    }
    match settings
        .resolved_larp_repo()
        .and_then(|repo| git_head_short(&repo))
    {
        Some(commit) => format!("larp source {commit}"),
        None => format!("larp {}", exe.display()),
    }
}

/// Whether a launch of `identity` first backs up the saves: the runner is not
/// the one that launched last (the very first launch has no last runner).
pub fn backup_before_launch(settings: &Settings, identity: &str) -> bool {
    settings
        .last_runner
        .as_deref()
        .is_some_and(|last| last != identity)
}

// ---------------------------------------------------------------------------
// Merging an earlier package install's own data into the shared folder.

/// How a merge went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Merge {
    /// The package data has nothing newer than the shared folder.
    Nothing,
    /// A larp.exe is running: nothing was done, try again later.
    Blocked,
    /// The newer data was copied over the shared folder.
    Merged {
        files: usize,
        /// The backup of the shared folder's earlier contents, when it had any.
        backup: Option<PathBuf>,
    },
}

/// Copies every file of `from` into `to`: a file that is not there yet, or is
/// older than the source's, is written; a file only `to` has stays. Files that
/// cannot be read are skipped. Returns how many were written.
fn copy_newer(from: &Path, to: &Path) -> std::io::Result<usize> {
    std::fs::create_dir_all(to)?;
    let mut copied = 0;
    for entry in std::fs::read_dir(from)? {
        let Ok(entry) = entry else { continue };
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copied += copy_newer(&entry.path(), &target).unwrap_or(0);
            continue;
        }
        let source_time = entry.metadata().and_then(|meta| meta.modified()).ok();
        let newer = match (
            source_time,
            std::fs::metadata(&target).and_then(|m| m.modified()),
        ) {
            (_, Err(_)) => true,
            (Some(source), Ok(have)) => source > have,
            (None, Ok(_)) => false,
        };
        if newer && std::fs::copy(entry.path(), &target).is_ok() {
            copied += 1;
        }
    }
    Ok(copied)
}

/// Whether `name` is one of the two subtrees of a title folder that follow
/// the newer copy exactly: `saves` and `storage` (any case).
fn is_mirrored(name: &str) -> bool {
    name.eq_ignore_ascii_case("saves") || name.eq_ignore_ascii_case("storage")
}

/// Makes `to` the same as `from`: every file of `from` is written (over the
/// one that is there), then everything in `to` that `from` does not have is
/// deleted. A file in the way of a folder (or the other way round) is
/// replaced. Files that cannot be read are skipped (and what they would have
/// replaced is left). Returns how many files were written.
fn mirror(from: &Path, to: &Path) -> std::io::Result<usize> {
    std::fs::create_dir_all(to)?;
    let mut copied = 0;
    let mut wanted: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(from)? {
        let Ok(entry) = entry else { continue };
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name();
        wanted.push(name.to_string_lossy().to_lowercase());
        let target = to.join(&name);
        if kind.is_dir() {
            if target.is_file() {
                std::fs::remove_file(&target)?;
            }
            copied += mirror(&entry.path(), &target).unwrap_or(0);
        } else {
            if target.is_dir() {
                std::fs::remove_dir_all(&target)?;
            }
            if std::fs::copy(entry.path(), &target).is_ok() {
                copied += 1;
            }
        }
    }
    for entry in std::fs::read_dir(to)? {
        let Ok(entry) = entry else { continue };
        if wanted.contains(&entry.file_name().to_string_lossy().to_lowercase()) {
            continue;
        }
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            std::fs::remove_dir_all(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(copied)
}

/// Brings the newer data root `from` into the shared `to`. For each title
/// folder (`<root>\<TITLEID>`, the `00000000` system one included) the
/// `saves` and `storage` subtrees that `from` has are mirrored (the game
/// rotates its save generations, so a leftover `v5` next to the newer `v6`
/// would be wrong); everything else (`settings.ini`, `crashes.log`, backups of
/// them, `temp`) keeps the gentler rule of [`copy_newer`]: the newer file wins,
/// files only `to` has stay. Nothing outside those two subtrees is deleted.
/// Returns how many files were written.
fn merge_data_roots(from: &Path, to: &Path) -> std::io::Result<usize> {
    std::fs::create_dir_all(to)?;
    let mut copied = 0;
    for title in std::fs::read_dir(from)? {
        let Ok(title) = title else { continue };
        let Ok(kind) = title.file_type() else {
            continue;
        };
        let target = to.join(title.file_name());
        if !kind.is_dir() {
            // A file at the root of the data folder: the gentle rule.
            copied += copy_newer_file(&title.path(), &target);
            continue;
        }
        std::fs::create_dir_all(&target)?;
        for entry in std::fs::read_dir(title.path())? {
            let Ok(entry) = entry else { continue };
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name();
            let inner = target.join(&name);
            if kind.is_dir() && is_mirrored(&name.to_string_lossy()) {
                copied += mirror(&entry.path(), &inner).unwrap_or(0);
            } else if kind.is_dir() {
                copied += copy_newer(&entry.path(), &inner).unwrap_or(0);
            } else {
                copied += copy_newer_file(&entry.path(), &inner);
            }
        }
    }
    Ok(copied)
}

/// Copies one file when `to` is not there or is older. Returns 1 when it
/// wrote the file.
fn copy_newer_file(from: &Path, to: &Path) -> usize {
    let source = std::fs::metadata(from)
        .and_then(|meta| meta.modified())
        .ok();
    let newer = match (
        source,
        std::fs::metadata(to).and_then(|meta| meta.modified()),
    ) {
        (_, Err(_)) => true,
        (Some(source), Ok(have)) => source > have,
        (None, Ok(_)) => false,
    };
    usize::from(newer && std::fs::copy(from, to).is_ok())
}

/// "Merge newest": when the package install's own data folder (`package_data`,
/// where an earlier launcher kept saves) has a save newer than any in the
/// shared folder (or the shared folder has none), first zips the shared
/// folder's current contents to `<backups>\saves-<stamp>-before-merge.zip`,
/// then brings the package data in ([`merge_data_roots`]): the `saves` and
/// `storage` subtrees of each title folder become the package data's exactly
/// (no mix of save generations), the rest follows "the newer file wins, files
/// only the shared folder has stay". `package_data` is never changed. Nothing
/// is done while `larp_running`.
pub fn merge_newest(
    package_data: &Path,
    shared: &Path,
    backups: &Path,
    stamp: &str,
    larp_running: bool,
) -> Result<Merge, String> {
    if larp_running {
        return Ok(Merge::Blocked);
    }
    let Some(package_newest) = newest_save_time(package_data) else {
        return Ok(Merge::Nothing);
    };
    let newer = match newest_save_time(shared) {
        None => true,
        Some(shared_newest) => package_newest > shared_newest,
    };
    if !newer {
        return Ok(Merge::Nothing);
    }
    let backup = backup_saves(shared, backups, "merge", stamp)
        .map_err(|why| format!("could not back up the saves before merging them: {why}"))?;
    let files = merge_data_roots(package_data, shared)
        .map_err(|error| format!("copying {}: {error}", package_data.display()))?;
    Ok(Merge::Merged { files, backup })
}

/// [`merge_newest`] for the real folders, once: when it has not run yet (or
/// was held back by a running larp.exe) and the shared folder is known. The
/// result is recorded in `settings` (`saves_merge_checked`,
/// `saves_merged_from`, `saves_merge_backup`, and the note not yet seen).
/// Returns whether `settings` changed (settings.toml has to be saved).
pub fn ensure_merged(settings: &mut Settings, larp_running: bool) -> bool {
    if settings.saves_merge_checked {
        return false;
    }
    let Some(shared) = settings::shared_saves_dir() else {
        return false;
    };
    let package_data = settings.larp_install_root().join("data");
    ensure_merged_in(
        settings,
        &package_data,
        &shared,
        &settings::backups_dir(),
        &local_stamp(),
        larp_running,
    )
}

/// [`ensure_merged`] with the folders given.
pub fn ensure_merged_in(
    settings: &mut Settings,
    package_data: &Path,
    shared: &Path,
    backups: &Path,
    stamp: &str,
    larp_running: bool,
) -> bool {
    if settings.saves_merge_checked {
        return false;
    }
    match merge_newest(package_data, shared, backups, stamp, larp_running) {
        Ok(Merge::Blocked) | Err(_) => false,
        Ok(Merge::Nothing) => {
            settings.saves_merge_checked = true;
            true
        }
        Ok(Merge::Merged { backup, .. }) => {
            settings.saves_merge_checked = true;
            settings.saves_merged_from = Some(package_data.display().to_string());
            settings.saves_merge_backup = backup.map(|path| path.display().to_string());
            settings.saves_note_seen = false;
            true
        }
    }
}

/// The one-time note on the Launch tab after a merge, until it has been shown
/// ([`Settings::saves_note_seen`]).
pub fn merge_note(settings: &Settings) -> Option<String> {
    if settings.saves_note_seen {
        return None;
    }
    merge_note_text(settings)
}

/// The note's text, whether or not it was seen (the page keeps showing it for
/// the rest of the session in which it first appeared).
pub fn merge_note_text(settings: &Settings) -> Option<String> {
    let from = settings.saves_merged_from.as_deref()?;
    let standard = "AppData\\Local\\larp\\data";
    Some(match settings.saves_merge_backup.as_deref() {
        Some(backup) => format!(
            "Your newest saves (from {from}) are now in larp's standard save folder, {standard}; the older copy there was backed up to {backup}"
        ),
        None => format!(
            "Your newest saves (from {from}) are now in larp's standard save folder, {standard}"
        ),
    })
}

// ---------------------------------------------------------------------------
// Before a launch.

/// What a launch has to do about the saves before starting larp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prep {
    /// Nothing: the same runner as last time, or the first launch.
    None,
    /// The saves were backed up (or there was nothing to back up).
    BackedUp(Option<PathBuf>),
}

/// The backup a launch of `identity` needs when the runner changed. A failed
/// backup is an `Err` with a message for the user (the launch is held back
/// unless they say "Launch anyway").
pub fn prepare_launch(settings: &Settings, identity: &str) -> Result<Prep, String> {
    prepare_launch_in(
        settings,
        identity,
        settings::shared_saves_dir().as_deref(),
        &settings::backups_dir(),
        &local_stamp(),
    )
}

/// [`prepare_launch`] with the folders given.
pub fn prepare_launch_in(
    settings: &Settings,
    identity: &str,
    saves: Option<&Path>,
    backups: &Path,
    stamp: &str,
) -> Result<Prep, String> {
    if !backup_before_launch(settings, identity) {
        return Ok(Prep::None);
    }
    let Some(saves) = saves else {
        return Ok(Prep::BackedUp(None));
    };
    backup_saves(saves, backups, identity, stamp)
        .map(Prep::BackedUp)
        .map_err(|why| format!("The saves could not be backed up before switching runner ({why})"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn put(path: &Path, bytes: &[u8], age_secs: u64) {
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("dirs");
        std::fs::write(path, bytes).expect("a file");
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .expect("open");
        file.set_modified(SystemTime::now() - Duration::from_secs(age_secs))
            .expect("a time");
    }

    fn names_in_zip(zip_path: &Path) -> Vec<String> {
        let mut archive =
            zip::ZipArchive::new(File::open(zip_path).expect("zip")).expect("an archive");
        let mut names: Vec<String> = (0..archive.len())
            .map(|i| {
                archive
                    .by_index(i)
                    .expect("entry")
                    .name()
                    .map(|n| n.to_string())
                    .unwrap_or_default()
            })
            .collect();
        names.sort();
        names
    }

    // -- newest ----------------------------------------------------------

    #[test]
    fn the_newest_save_is_the_newest_file_under_any_saves_folder() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let root = dir.path().join("data");
        assert_eq!(newest_save_time(&root), None, "no folder");
        put(&root.join("7952987A").join("settings.ini"), b"x", 1);
        assert_eq!(newest_save_time(&root), None, "a settings file is no save");
        put(
            &root.join("7952987A").join("saves").join("a").join("slot1"),
            b"x",
            500,
        );
        put(&root.join("00000000").join("Saves").join("slot"), b"x", 100);
        put(
            &root.join("7952987A").join("temp").join("dump.dmp"),
            b"x",
            2,
        );
        let newest = newest_save_time(&root).expect("a save");
        let age = SystemTime::now()
            .duration_since(newest)
            .expect("past")
            .as_secs();
        assert!((95..110).contains(&age), "{age}");
        assert!(newest_file_time(&root).expect("a file") > newest);
    }

    // -- backups ---------------------------------------------------------

    #[test]
    fn backup_names_carry_the_stamp_and_a_safe_short_runner() {
        assert_eq!(
            backup_name("20261205-181500", "larp v1.1.2-amd AMD package"),
            "saves-20261205-181500-before-larp-v1.1.2-amd-AMD-package.zip"
        );
        assert_eq!(short_tag("a/b\\c:d  e"), "a-b-c-d-e");
        assert_eq!(short_tag("///"), "runner");
        assert_eq!(short_tag(&"x".repeat(100)).len(), 40);
        assert_eq!(local_stamp().len(), "20261205-181500".len());
    }

    #[test]
    fn a_backup_zips_the_title_folders_without_temp_and_dumps() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let root = dir.path().join("data");
        let backups = dir.path().join("backups");
        put(
            &root.join("7952987A").join("saves").join("slot1.bin"),
            b"save one",
            5,
        );
        put(&root.join("7952987A").join("settings.ini"), b"[picture]", 5);
        put(
            &root
                .join("7952987A")
                .join("storage")
                .join("cloudpers")
                .join("p"),
            b"p",
            5,
        );
        put(&root.join("7952987A").join("crashes.log"), b"log", 5);
        put(
            &root
                .join("7952987A")
                .join("temp")
                .join("telemetrycache.dat"),
            b"t",
            5,
        );
        put(
            &root.join("7952987A").join("saves").join("crash.DMP"),
            b"d",
            5,
        );
        put(&root.join("00000000").join("saves").join("sys"), b"s", 5);
        let made = backup_saves(&root, &backups, "larp v1 AMD package", "20261205-181500")
            .expect("backed up")
            .expect("a zip");
        assert_eq!(
            made.file_name().and_then(|n| n.to_str()),
            Some("saves-20261205-181500-before-larp-v1-AMD-package.zip")
        );
        assert_eq!(
            names_in_zip(&made),
            [
                "00000000/saves/sys",
                "7952987A/crashes.log",
                "7952987A/saves/slot1.bin",
                "7952987A/settings.ini",
                "7952987A/storage/cloudpers/p",
            ],
            "no temp\\ and no .dmp"
        );
        // The content is the file's.
        let mut archive = zip::ZipArchive::new(File::open(&made).expect("zip")).expect("archive");
        let mut text = String::new();
        archive
            .by_name("7952987A/saves/slot1.bin")
            .expect("the save")
            .read_to_string(&mut text)
            .expect("read");
        assert_eq!(text, "save one");
        assert!(
            !backups
                .join("saves-20261205-181500-before-larp-v1-AMD-package.zip.part")
                .exists()
        );
        // Nothing to back up: no zip.
        let empty = dir.path().join("empty");
        std::fs::create_dir_all(&empty).expect("empty");
        assert_eq!(
            backup_saves(&empty, &backups, "x", "20261205-181501"),
            Ok(None)
        );
        assert_eq!(
            backup_saves(&dir.path().join("none"), &backups, "x", "20261205-181502"),
            Ok(None)
        );
        // A root with only temp files has nothing either.
        put(
            &dir.path().join("t").join("T1").join("temp").join("a"),
            b"a",
            1,
        );
        assert_eq!(
            backup_saves(&dir.path().join("t"), &backups, "x", "20261205-181503"),
            Ok(None)
        );
    }

    #[test]
    fn only_the_newest_ten_backups_are_kept() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let root = dir.path().join("data");
        let backups = dir.path().join("backups");
        put(&root.join("T").join("saves").join("s"), b"s", 1);
        for n in 0..13u32 {
            let stamp = format!("20261205-1800{n:02}");
            backup_saves(&root, &backups, "r", &stamp)
                .expect("ok")
                .expect("zip");
        }
        // Other files are never touched.
        std::fs::write(backups.join("notes.txt"), b"x").expect("notes");
        prune_backups(&backups, BACKUPS_KEEP);
        let mut left: Vec<String> = std::fs::read_dir(&backups)
            .expect("dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("saves-"))
            .collect();
        left.sort();
        assert_eq!(left.len(), 10, "{left:?}");
        assert_eq!(
            left[0], "saves-20261205-180003-before-r.zip",
            "the oldest three went"
        );
        assert_eq!(left[9], "saves-20261205-180012-before-r.zip");
        assert!(backups.join("notes.txt").exists());
    }

    #[test]
    fn a_backup_is_made_only_when_the_runner_changed() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let saves = dir.path().join("saves");
        let backups = dir.path().join("backups");
        put(&saves.join("T").join("saves").join("s"), b"s", 1);
        let mut settings = Settings::default();
        let identity = "larp v1.1.2-amd AMD package";
        let run = |settings: &Settings, identity: &str, stamp: &str| {
            prepare_launch_in(settings, identity, Some(&saves), &backups, stamp)
        };
        // The very first launch: no last runner, no backup.
        assert_eq!(run(&settings, identity, "20261205-190000"), Ok(Prep::None));
        assert!(!backups.exists());
        // The same runner: none.
        settings.last_runner = Some(identity.to_string());
        assert_eq!(run(&settings, identity, "20261205-190001"), Ok(Prep::None));
        assert!(!backups.exists());
        // Another runner: a backup, named for it.
        let made = run(&settings, "larp source 3b2e99f", "20261205-190002").expect("ok");
        let Prep::BackedUp(Some(zip_path)) = made else {
            panic!("expected a backup, got {made:?}");
        };
        assert_eq!(
            zip_path.file_name().and_then(|n| n.to_str()),
            Some("saves-20261205-190002-before-larp-source-3b2e99f.zip")
        );
        assert_eq!(names_in_zip(&zip_path), ["T/saves/s"]);
        // Nothing to back up still lets the launch go on.
        let none = prepare_launch_in(
            &settings,
            "larp source 3b2e99f",
            Some(&dir.path().join("nowhere")),
            &backups,
            "20261205-190003",
        );
        assert_eq!(none, Ok(Prep::BackedUp(None)));
    }

    #[test]
    fn a_failed_backup_is_an_error_with_a_message() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let saves = dir.path().join("saves");
        put(&saves.join("T").join("saves").join("s"), b"s", 1);
        // The backups folder cannot be made: its parent is a file.
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"x").expect("a file");
        let settings = Settings {
            last_runner: Some("larp a".into()),
            ..Default::default()
        };
        let error = prepare_launch_in(
            &settings,
            "larp b",
            Some(&saves),
            &blocker.join("backups"),
            "20261205-190000",
        )
        .expect_err("fails");
        assert!(
            error.starts_with("The saves could not be backed up before switching runner"),
            "{error}"
        );
    }

    // -- the runner ---------------------------------------------------------

    #[test]
    fn the_runner_is_named_by_its_package_or_its_source_commit() {
        let dir = tempfile::tempdir().expect("a temp dir");
        // A package install.
        let home = dir.path().join("larp");
        std::fs::create_dir_all(home.join("bin")).expect("bin");
        std::fs::write(home.join("bin").join("larp.exe"), b"MZ").expect("exe");
        std::fs::write(home.join("BUILD.txt"), "larp v1.1.2-amd [AMD] - x\n").expect("build");
        let settings = Settings {
            larp_home: Some(home.clone()),
            ..Default::default()
        };
        assert_eq!(runner_identity(&settings), "larp v1.1.2-amd AMD package");
        // A source clone: its exe in target\release, its commit from .git.
        let clone = dir.path().join("clone");
        std::fs::create_dir_all(clone.join("target").join("release")).expect("release");
        std::fs::write(clone.join("target").join("release").join("larp.exe"), b"MZ").expect("exe");
        std::fs::write(clone.join(".larp-root"), b"").expect("root");
        std::fs::create_dir_all(clone.join(".git").join("refs").join("heads")).expect("git");
        std::fs::write(
            clone.join(".git").join("HEAD"),
            "ref: refs/heads/amd-test\n",
        )
        .expect("head");
        std::fs::write(
            clone
                .join(".git")
                .join("refs")
                .join("heads")
                .join("amd-test"),
            "3b2e99f0123456789012345678901234567890ab\n",
        )
        .expect("ref");
        let settings = Settings {
            larp_exe: Some(clone.join("target").join("release").join("larp.exe")),
            larp_repo: Some(clone.clone()),
            larp_home: Some(dir.path().join("nothing")),
            ..Default::default()
        };
        assert_eq!(runner_identity(&settings), "larp source 3b2e99f");
        // A packed ref, and a detached head.
        std::fs::remove_file(
            clone
                .join(".git")
                .join("refs")
                .join("heads")
                .join("amd-test"),
        )
        .expect("rm");
        std::fs::write(
            clone.join(".git").join("packed-refs"),
            "# pack-refs\nabcdef0123456789012345678901234567890123 refs/heads/amd-test\n",
        )
        .expect("packed");
        assert_eq!(runner_identity(&settings), "larp source abcdef0");
        std::fs::write(
            clone.join(".git").join("HEAD"),
            "0123456789abcdef0123456789abcdef01234567\n",
        )
        .expect("head");
        assert_eq!(runner_identity(&settings), "larp source 0123456");
        // A larp.exe that is neither: its path.
        let lone = dir.path().join("lone").join("larp.exe");
        std::fs::create_dir_all(lone.parent().expect("dir")).expect("lone");
        std::fs::write(&lone, b"MZ").expect("exe");
        let settings = Settings {
            larp_exe: Some(lone.clone()),
            larp_home: Some(dir.path().join("nothing")),
            ..Default::default()
        };
        assert_eq!(
            runner_identity(&settings),
            format!("larp {}", lone.display())
        );
        // No larp.exe at all.
        let settings = Settings {
            larp_home: Some(dir.path().join("nothing")),
            ..Default::default()
        };
        assert_eq!(runner_identity(&settings), "larp");
    }

    // -- merge newest ---------------------------------------------------------

    struct World {
        _dir: tempfile::TempDir,
        package: PathBuf,
        shared: PathBuf,
        backups: PathBuf,
    }

    fn world() -> World {
        let dir = tempfile::tempdir().expect("a temp dir");
        let root = dir.path().to_path_buf();
        World {
            package: root.join("larp").join("data"),
            shared: root.join("appdata").join("larp").join("data"),
            backups: root.join("backups"),
            _dir: dir,
        }
    }

    #[test]
    fn newer_package_saves_are_merged_over_the_shared_folder_after_a_backup() {
        let w = world();
        // The package install's data: a newer save, a newer settings file, a new file.
        put(
            &w.package.join("T").join("saves").join("slot1"),
            b"package slot1",
            100,
        );
        put(
            &w.package.join("T").join("saves").join("slot2"),
            b"package slot2",
            100,
        );
        put(
            &w.package.join("T").join("settings.ini"),
            b"package ini",
            100,
        );
        // The shared folder: an older slot1, a NEWER settings.ini (kept), a file only it has.
        put(
            &w.shared.join("T").join("saves").join("slot1"),
            b"shared slot1",
            9000,
        );
        put(&w.shared.join("T").join("settings.ini"), b"shared ini", 10);
        put(
            &w.shared.join("T").join("storage").join("only"),
            b"only shared",
            9000,
        );
        put(
            &w.shared.join("T").join("temp").join("dump.dmp"),
            b"dump",
            9000,
        );
        let before_package = newest_file_time(&w.package);
        let result = merge_newest(&w.package, &w.shared, &w.backups, "20261205-200000", false)
            .expect("merged");
        let Merge::Merged { files, backup } = result else {
            panic!("expected a merge, got {result:?}");
        };
        assert_eq!(
            files, 2,
            "slot1 and slot2; the shared settings.ini is newer"
        );
        let backup = backup.expect("the shared folder was backed up first");
        assert_eq!(
            backup.file_name().and_then(|n| n.to_str()),
            Some("saves-20261205-200000-before-merge.zip")
        );
        assert_eq!(
            names_in_zip(&backup),
            ["T/saves/slot1", "T/settings.ini", "T/storage/only"],
            "the earlier contents, without temp"
        );
        // The shared folder now.
        let read = |p: PathBuf| std::fs::read_to_string(p).expect("file");
        assert_eq!(
            read(w.shared.join("T").join("saves").join("slot1")),
            "package slot1"
        );
        assert_eq!(
            read(w.shared.join("T").join("saves").join("slot2")),
            "package slot2"
        );
        assert_eq!(read(w.shared.join("T").join("settings.ini")), "shared ini");
        assert_eq!(
            read(w.shared.join("T").join("storage").join("only")),
            "only shared"
        );
        // The package data was only read.
        assert_eq!(
            read(w.package.join("T").join("saves").join("slot1")),
            "package slot1"
        );
        assert_eq!(
            read(w.package.join("T").join("settings.ini")),
            "package ini"
        );
        assert_eq!(newest_file_time(&w.package), before_package);
        // The backup holds the older save.
        let mut archive = zip::ZipArchive::new(File::open(&backup).expect("zip")).expect("archive");
        let mut text = String::new();
        archive
            .by_name("T/saves/slot1")
            .expect("slot1")
            .read_to_string(&mut text)
            .expect("read");
        assert_eq!(text, "shared slot1");
    }

    #[test]
    fn a_shared_folder_without_saves_takes_the_package_data_with_no_backup_of_nothing() {
        let w = world();
        put(
            &w.package.join("T").join("saves").join("slot1"),
            b"package slot1",
            100,
        );
        // The shared folder does not exist yet.
        let result = merge_newest(&w.package, &w.shared, &w.backups, "20261205-200001", false)
            .expect("merged");
        assert_eq!(
            result,
            Merge::Merged {
                files: 1,
                backup: None
            }
        );
        assert!(w.shared.join("T").join("saves").join("slot1").is_file());
        assert!(!w.backups.exists(), "there was nothing to back up");
    }

    #[test]
    fn nothing_is_merged_when_the_shared_copy_is_newer_or_there_is_nothing_to_merge() {
        let w = world();
        put(
            &w.package.join("T").join("saves").join("slot1"),
            b"package",
            1000,
        );
        put(
            &w.shared.join("T").join("saves").join("slot1"),
            b"shared",
            10,
        );
        assert_eq!(
            merge_newest(&w.package, &w.shared, &w.backups, "20261205-200002", false),
            Ok(Merge::Nothing)
        );
        assert_eq!(
            std::fs::read_to_string(w.shared.join("T").join("saves").join("slot1")).expect("file"),
            "shared"
        );
        assert!(!w.backups.exists());
        // Package data with no save in it, or none at all.
        let w2 = world();
        put(&w2.package.join("T").join("settings.ini"), b"x", 1);
        assert_eq!(
            merge_newest(
                &w2.package,
                &w2.shared,
                &w2.backups,
                "20261205-200003",
                false
            ),
            Ok(Merge::Nothing)
        );
        let w3 = world();
        assert_eq!(
            merge_newest(
                &w3.package,
                &w3.shared,
                &w3.backups,
                "20261205-200004",
                false
            ),
            Ok(Merge::Nothing)
        );
        assert!(!w3.shared.exists(), "nothing was created");
    }

    #[test]
    fn nothing_is_merged_while_larp_runs() {
        let w = world();
        put(
            &w.package.join("T").join("saves").join("slot1"),
            b"package",
            100,
        );
        assert_eq!(
            merge_newest(&w.package, &w.shared, &w.backups, "20261205-200005", true),
            Ok(Merge::Blocked)
        );
        assert!(!w.shared.exists() && !w.backups.exists());
        // The settings stay "not checked", so the merge happens later.
        let mut settings = Settings::default();
        assert!(!ensure_merged_in(
            &mut settings,
            &w.package,
            &w.shared,
            &w.backups,
            "20261205-200005",
            true
        ));
        assert!(!settings.saves_merge_checked);
        assert!(ensure_merged_in(
            &mut settings,
            &w.package,
            &w.shared,
            &w.backups,
            "20261205-200006",
            false
        ));
        assert!(settings.saves_merge_checked);
        assert!(w.shared.join("T").join("saves").join("slot1").is_file());
    }

    #[test]
    fn the_merge_is_recorded_once_with_its_note() {
        let w = world();
        put(
            &w.package.join("T").join("saves").join("slot1"),
            b"package",
            100,
        );
        put(
            &w.shared.join("T").join("saves").join("slot1"),
            b"shared",
            9000,
        );
        let mut settings = Settings::default();
        assert_eq!(merge_note(&settings), None);
        assert!(ensure_merged_in(
            &mut settings,
            &w.package,
            &w.shared,
            &w.backups,
            "20261205-200007",
            false
        ));
        assert!(settings.saves_merge_checked);
        assert_eq!(
            settings.saves_merged_from.as_deref(),
            Some(w.package.display().to_string().as_str())
        );
        let backup = settings.saves_merge_backup.clone().expect("a backup path");
        assert!(
            backup.ends_with("saves-20261205-200007-before-merge.zip"),
            "{backup}"
        );
        let note = merge_note(&settings).expect("a note");
        assert_eq!(
            note,
            format!(
                "Your newest saves (from {}) are now in larp's standard save folder, AppData\\Local\\larp\\data; the older copy there was backed up to {backup}",
                w.package.display()
            )
        );
        // Dismissed: gone. Run again: nothing happens, nothing is overwritten.
        settings.saves_note_seen = true;
        assert_eq!(merge_note(&settings), None);
        put(
            &w.package.join("T").join("saves").join("slot1"),
            b"package again",
            1,
        );
        assert!(!ensure_merged_in(
            &mut settings,
            &w.package,
            &w.shared,
            &w.backups,
            "20261205-200008",
            false
        ));
        assert_eq!(
            std::fs::read_to_string(w.shared.join("T").join("saves").join("slot1")).expect("file"),
            "package"
        );
        // Nothing newer: recorded as checked, with no note.
        let w2 = world();
        let mut quiet = Settings::default();
        assert!(ensure_merged_in(
            &mut quiet,
            &w2.package,
            &w2.shared,
            &w2.backups,
            "20261205-200009",
            false
        ));
        assert!(quiet.saves_merge_checked);
        assert_eq!(quiet.saves_merged_from, None);
        assert_eq!(merge_note(&quiet), None);
    }

    #[test]
    fn a_failed_backup_stops_the_merge_and_leaves_both_folders_alone() {
        let w = world();
        put(
            &w.package.join("T").join("saves").join("slot1"),
            b"package",
            100,
        );
        put(
            &w.shared.join("T").join("saves").join("slot1"),
            b"shared",
            9000,
        );
        let blocker = w._dir.path().join("blocker");
        std::fs::write(&blocker, b"x").expect("a file");
        let error = merge_newest(
            &w.package,
            &w.shared,
            &blocker.join("b"),
            "20261205-200010",
            false,
        )
        .expect_err("fails");
        assert!(
            error.starts_with("could not back up the saves before merging them"),
            "{error}"
        );
        assert_eq!(
            std::fs::read_to_string(w.shared.join("T").join("saves").join("slot1")).expect("file"),
            "shared"
        );
    }

    // -- generations must not mix -----------------------------------------------

    const CONTAINER: &str = "0009000000000001/00000000-0000-0000-0000-00007952987a";

    fn gen_path(root: &Path, title: &str, subtree: &str, generation: &str, file: &str) -> PathBuf {
        let mut path = root.join(title).join(subtree);
        for part in CONTAINER.split('/') {
            path = path.join(part);
        }
        path.join("Player~x").join(generation).join(file)
    }

    fn tree(root: &Path) -> Vec<String> {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).expect("dir").flatten() {
                let path = entry.path();
                let relative = path
                    .strip_prefix(root)
                    .expect("inside")
                    .display()
                    .to_string();
                if path.is_dir() {
                    out.push(format!("{relative}\\"));
                    walk(root, &path, out);
                } else {
                    out.push(relative);
                }
            }
        }
        let mut out = Vec::new();
        walk(root, root, &mut out);
        out.sort();
        out
    }

    #[test]
    fn a_rotated_save_generation_replaces_the_old_one_instead_of_sitting_next_to_it() {
        let w = world();
        // The older shared copy: generation v5. The newer package copy: v6
        // (the game rotated; v5 is gone there), a newer settings.ini.
        for file in ["0", "1", "manifest"] {
            put(
                &gen_path(&w.shared, "T", "saves", "v5", file),
                b"old gen",
                9000,
            );
            put(
                &gen_path(&w.package, "T", "saves", "v6", file),
                b"new gen",
                100,
            );
        }
        put(
            &w.shared.join("T").join("settings.ini"),
            b"shared ini",
            9000,
        );
        put(
            &w.package.join("T").join("settings.ini"),
            b"package ini",
            100,
        );
        let result = merge_newest(&w.package, &w.shared, &w.backups, "20261205-210000", false)
            .expect("merged");
        let Merge::Merged { files, backup } = result else {
            panic!("expected a merge, got {result:?}");
        };
        assert_eq!(files, 4, "three generation files and the settings file");
        // Only v6 is under saves\ now; v5 is gone from the shared folder.
        assert!(!gen_path(&w.shared, "T", "saves", "v5", "0").exists());
        assert!(
            !gen_path(&w.shared, "T", "saves", "v5", "manifest")
                .parent()
                .expect("a dir")
                .exists(),
            "not even the v5 folder is left"
        );
        for file in ["0", "1", "manifest"] {
            assert_eq!(
                std::fs::read(gen_path(&w.shared, "T", "saves", "v6", file)).expect("file"),
                b"new gen"
            );
        }
        assert_eq!(
            tree(&w.shared.join("T").join("saves")),
            tree(&w.package.join("T").join("saves"))
        );
        // settings.ini is the newer one.
        assert_eq!(
            std::fs::read(w.shared.join("T").join("settings.ini")).expect("ini"),
            b"package ini"
        );
        // v5 is inside the backup zip, with the old shared settings.ini.
        let names = names_in_zip(&backup.expect("a backup"));
        assert!(
            names.iter().any(|n| n.ends_with("Player~x/v5/manifest")),
            "{names:?}"
        );
        assert!(names.contains(&"T/settings.ini".to_string()), "{names:?}");
    }

    #[test]
    fn storage_is_mirrored_too_and_nothing_outside_saves_and_storage_is_deleted() {
        let w = world();
        put(&w.package.join("T").join("saves").join("slot"), b"new", 100);
        put(
            &w.package
                .join("T")
                .join("storage")
                .join("cloudpers")
                .join("p2"),
            b"p2",
            100,
        );
        put(
            &w.package.join("T").join("settings.ini"),
            b"package ini",
            100,
        );
        put(
            &w.package.join("00000000").join("saves").join("sys2"),
            b"sys2",
            100,
        );
        // Shared: older versions of those, extras inside saves\ and storage\
        // (to go), and extras elsewhere (to stay).
        put(&w.shared.join("T").join("saves").join("slot"), b"old", 9000);
        put(
            &w.shared.join("T").join("saves").join("gone").join("deep"),
            b"x",
            9000,
        );
        put(
            &w.shared
                .join("T")
                .join("storage")
                .join("cloudpers")
                .join("p1"),
            b"p1",
            9000,
        );
        put(
            &w.shared
                .join("T")
                .join("storage")
                .join("cloudcache")
                .join("c"),
            b"c",
            9000,
        );
        put(
            &w.shared.join("T").join("settings.ini"),
            b"shared ini",
            9000,
        );
        put(&w.shared.join("T").join("settings.ini.bak-1"), b"bak", 9000);
        put(&w.shared.join("T").join("crashes.log"), b"crashes", 9000);
        put(
            &w.shared.join("T").join("temp").join("dump.dmp"),
            b"dump",
            9000,
        );
        put(
            &w.shared.join("T").join("other").join("keep"),
            b"keep",
            9000,
        );
        put(
            &w.shared.join("00000000").join("saves").join("sys1"),
            b"sys1",
            9000,
        );
        put(
            &w.shared.join("00000000").join("crashes.log"),
            b"sys crashes",
            9000,
        );
        put(
            &w.shared.join("OnlyHere").join("saves").join("s"),
            b"s",
            9000,
        );
        merge_newest(&w.package, &w.shared, &w.backups, "20261205-210001", false).expect("merged");
        let read = |p: PathBuf| std::fs::read_to_string(p).expect("file");
        // saves\ and storage\ are the package copy's, nothing else in them.
        assert_eq!(
            tree(&w.shared.join("T").join("saves")),
            tree(&w.package.join("T").join("saves"))
        );
        assert_eq!(
            tree(&w.shared.join("T").join("storage")),
            tree(&w.package.join("T").join("storage"))
        );
        assert_eq!(read(w.shared.join("T").join("saves").join("slot")), "new");
        assert!(
            !w.shared
                .join("T")
                .join("storage")
                .join("cloudcache")
                .exists(),
            "mirrored away"
        );
        assert!(
            !w.shared
                .join("T")
                .join("storage")
                .join("cloudpers")
                .join("p1")
                .exists()
        );
        // The system folder follows the same rule.
        assert_eq!(
            tree(&w.shared.join("00000000").join("saves")),
            tree(&w.package.join("00000000").join("saves"))
        );
        // Outside those two subtrees nothing is deleted; the newer file wins.
        assert_eq!(read(w.shared.join("T").join("settings.ini")), "package ini");
        assert_eq!(read(w.shared.join("T").join("settings.ini.bak-1")), "bak");
        assert_eq!(read(w.shared.join("T").join("crashes.log")), "crashes");
        assert_eq!(
            read(w.shared.join("T").join("temp").join("dump.dmp")),
            "dump"
        );
        assert_eq!(read(w.shared.join("T").join("other").join("keep")), "keep");
        assert_eq!(
            read(w.shared.join("00000000").join("crashes.log")),
            "sys crashes"
        );
        assert_eq!(
            read(w.shared.join("OnlyHere").join("saves").join("s")),
            "s",
            "a title the newer copy does not have is left alone"
        );
        // A title whose newer copy has no saves\ keeps the shared saves\.
        let w2 = world();
        put(&w2.package.join("A").join("saves").join("s"), b"new", 100);
        put(&w2.package.join("B").join("settings.ini"), b"b ini", 100);
        put(
            &w2.shared.join("B").join("saves").join("keep"),
            b"keep",
            9000,
        );
        put(
            &w2.shared.join("B").join("storage").join("keep"),
            b"keep",
            9000,
        );
        merge_newest(
            &w2.package,
            &w2.shared,
            &w2.backups,
            "20261205-210002",
            false,
        )
        .expect("merged");
        assert!(w2.shared.join("B").join("saves").join("keep").is_file());
        assert!(w2.shared.join("B").join("storage").join("keep").is_file());
    }

    #[test]
    fn a_file_where_the_other_copy_has_a_folder_is_replaced_in_the_mirrored_trees() {
        let w = world();
        put(
            &w.package.join("T").join("saves").join("a").join("deep"),
            b"folder",
            100,
        );
        put(&w.package.join("T").join("saves").join("b"), b"file", 100);
        put(
            &w.shared.join("T").join("saves").join("a"),
            b"file where a folder goes",
            9000,
        );
        put(
            &w.shared.join("T").join("saves").join("b").join("deep"),
            b"folder where a file goes",
            9000,
        );
        merge_newest(&w.package, &w.shared, &w.backups, "20261205-210003", false).expect("merged");
        assert_eq!(
            tree(&w.shared.join("T").join("saves")),
            tree(&w.package.join("T").join("saves"))
        );
        assert_eq!(
            std::fs::read(w.shared.join("T").join("saves").join("b")).expect("file"),
            b"file"
        );
    }

    #[test]
    fn a_newer_shared_copy_keeps_its_generation_and_nothing_is_touched() {
        let w = world();
        put(
            &gen_path(&w.package, "T", "saves", "v5", "0"),
            b"old gen",
            9000,
        );
        put(
            &gen_path(&w.shared, "T", "saves", "v6", "0"),
            b"new gen",
            100,
        );
        put(
            &gen_path(&w.shared, "T", "saves", "v5", "0"),
            b"stale",
            20000,
        );
        let before = tree(&w.shared);
        assert_eq!(
            merge_newest(&w.package, &w.shared, &w.backups, "20261205-210004", false),
            Ok(Merge::Nothing)
        );
        assert_eq!(tree(&w.shared), before);
        assert!(!w.backups.exists(), "no backup either");
    }
}
