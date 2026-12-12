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

use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::fs::MetadataExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::larp_release as release;
use crate::settings::{self, Settings};

/// How many backups are kept in `<base>\backups`.
pub const BACKUPS_KEEP: usize = 10;

/// Windows file attribute marking a symlink or NTFS directory junction.
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

/// `CREATE_NO_WINDOW`: `cmd.exe /C mklink /J` runs with no console window.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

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

// ---------------------------------------------------------------------------
// Isolated per-port data directory with live NTFS save junctions.

/// Where a non-`larp` port should keep its own `settings.ini` / `controls.ini`
/// / `crashes.log` while sharing live saves with `larp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortDataDir {
    /// The directory to pass as the port's `*_DATA_DIR`.
    pub data_dir: PathBuf,
    /// True when `data_dir` is the port's own isolated folder with live
    /// junctions for `saves` (and `storage`); false when it fell back
    /// to `shared_saves` directly.
    pub isolated: bool,
    /// Non-fatal explanation when falling back or when existing saves
    /// were merged before linking.
    pub note: Option<String>,
}

/// Whether `name` is an 8-hex-digit title folder name (such as `7952987A` or
/// `00000000`).
fn is_title_id_hex(name: &str) -> bool {
    name.len() == 8 && name.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn push_unique_id(out: &mut Vec<String>, id: &str) {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return;
    }
    let canonical = if is_title_id_hex(trimmed) {
        trimmed.to_ascii_uppercase()
    } else {
        trimmed.to_string()
    };
    if !out
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(&canonical))
    {
        out.push(canonical);
    }
}

/// Collects the title IDs to link for a launch: the title ID from the
/// `MicrosoftGame.Config` beside `game_exe` (if any), followed by any existing
/// 8-hex-digit title folders in `shared_saves`.
pub fn title_ids_for_game(game_exe: Option<&Path>, shared_saves: &Path) -> Vec<String> {
    let mut ids = Vec::new();
    if let Some(exe) = game_exe
        && let Some(config) = crate::settings::larp_ini::game_config_beside(exe)
        && let Ok(text) = std::fs::read_to_string(config)
        && let Some(id) = crate::settings::larp_ini::title_id_from_config(&text)
    {
        push_unique_id(&mut ids, &id);
    }
    if let Ok(entries) = std::fs::read_dir(shared_saves) {
        let mut found: Vec<String> = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                is_title_id_hex(&name).then_some(name)
            })
            .collect();
        found.sort_by_key(|name| name.to_ascii_uppercase());
        for name in found {
            push_unique_id(&mut ids, &name);
        }
    }
    ids
}

fn is_reparse_point(meta: &std::fs::Metadata) -> bool {
    (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

fn same_canonical_target(link_path: &Path, target_path: &Path) -> bool {
    match (
        std::fs::canonicalize(link_path),
        std::fs::canonicalize(target_path),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn create_junction(link_path: &Path, target_path: &Path) -> Result<(), String> {
    let status = Command::new("cmd.exe")
        .args(["/C", "mklink", "/J"])
        .arg(link_path)
        .arg(target_path)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| format!("failed to run mklink /J: {err}"))?;
    if !status.success() {
        return Err(format!("mklink /J exited with {status}"));
    }
    let meta = std::fs::symlink_metadata(link_path)
        .map_err(|err| format!("created link missing ({err})"))?;
    if !is_reparse_point(&meta) || !same_canonical_target(link_path, target_path) {
        let _ = std::fs::remove_dir(link_path);
        return Err("created directory is not a valid junction to target".to_string());
    }
    Ok(())
}

/// Prepares `port_data_dir` so the port keeps its own `settings.ini`,
/// `controls.ini`, and `crashes.log` while `<port_data_dir>\<id>\saves` and
/// `<port_data_dir>\<id>\storage` are live NTFS directory junctions into
/// `shared_saves`. Falls back cleanly to `shared_saves` if no title IDs are
/// known yet or if junction creation fails.
pub fn prepare_port_data_dir(
    port_data_dir: &Path,
    shared_saves: &Path,
    title_ids: &[String],
    backups: &Path,
    stamp: &str,
) -> PortDataDir {
    let fallback = |why: Option<String>| PortDataDir {
        data_dir: shared_saves.to_path_buf(),
        isolated: false,
        note: why,
    };

    if let Err(err) = std::fs::create_dir_all(shared_saves) {
        return fallback(Some(format!(
            "Could not create shared saves dir {} ({err}); using it directly.",
            shared_saves.display()
        )));
    }
    if let Err(err) = std::fs::create_dir_all(port_data_dir) {
        return fallback(Some(format!(
            "Could not create port data dir {} ({err}); using {} directly.",
            port_data_dir.display(),
            shared_saves.display()
        )));
    }
    if same_canonical_target(port_data_dir, shared_saves) {
        return fallback(None);
    }

    let mut targets: Vec<String> = Vec::new();
    let mut explicit_zero = false;
    for id in title_ids {
        let trimmed = id.trim();
        if trimmed == "00000000" {
            explicit_zero = true;
        }
        push_unique_id(&mut targets, trimmed);
    }
    if let Ok(entries) = std::fs::read_dir(shared_saves) {
        let mut existing: Vec<String> = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                is_title_id_hex(&name).then_some(name)
            })
            .collect();
        existing.sort_by_key(|name| name.to_ascii_uppercase());
        for name in existing {
            push_unique_id(&mut targets, &name);
        }
    }

    // For "00000000", only link saves and storage if it already exists in
    // shared_saves or was explicitly requested in title_ids.
    let zero_in_shared = shared_saves.join("00000000").is_dir();
    targets.retain(|id| id != "00000000" || zero_in_shared || explicit_zero);

    if targets.is_empty() {
        return fallback(None);
    }

    let mut notes: Vec<String> = Vec::new();
    let mut backed_up_shared = false;
    let mut backed_up_port = false;

    for id in &targets {
        let shared_title = shared_saves.join(id);
        let port_title = port_data_dir.join(id);
        if let Err(err) = std::fs::create_dir_all(&port_title) {
            return fallback(Some(format!(
                "Could not prepare {} ({err}); sharing {} directly.",
                port_title.display(),
                shared_saves.display()
            )));
        }

        for sub in ["saves", "storage"] {
            let target_path = shared_title.join(sub);
            let link_path = port_title.join(sub);
            if let Err(err) = std::fs::create_dir_all(&target_path) {
                return fallback(Some(format!(
                    "Could not create {} ({err}); sharing {} directly.",
                    target_path.display(),
                    shared_saves.display()
                )));
            }

            match std::fs::symlink_metadata(&link_path) {
                Ok(meta) if is_reparse_point(&meta) => {
                    if same_canonical_target(&link_path, &target_path) {
                        continue;
                    }
                    // Stale or broken junction/symlink: remove only the link entry.
                    if let Err(err) = std::fs::remove_dir(&link_path) {
                        return fallback(Some(format!(
                            "Could not replace stale link {} ({err}); sharing {} directly.",
                            link_path.display(),
                            shared_saves.display()
                        )));
                    }
                }
                Ok(meta) if meta.is_dir() => {
                    if let Some(local_newest) = newest_file_time(&link_path) {
                        let shared_is_older = newest_file_time(&target_path)
                            .is_none_or(|shared_newest| local_newest > shared_newest);
                        if shared_is_older {
                            if !backed_up_shared {
                                if let Err(why) =
                                    backup_saves(shared_saves, backups, "link-merge", stamp)
                                {
                                    return fallback(Some(format!(
                                        "Could not back up shared saves before merging {} ({why}); sharing {} directly.",
                                        link_path.display(),
                                        shared_saves.display()
                                    )));
                                }
                                backed_up_shared = true;
                            }
                            if let Err(err) = mirror(&link_path, &target_path) {
                                return fallback(Some(format!(
                                    "Could not merge {} into shared saves ({err}); sharing {} directly.",
                                    link_path.display(),
                                    shared_saves.display()
                                )));
                            }
                            notes.push(format!(
                                "Merged newer {id}\\{sub} from {} into shared saves before linking.",
                                port_data_dir.display()
                            ));
                        } else if !backed_up_port {
                            if let Err(why) =
                                backup_saves(port_data_dir, backups, "port-local", stamp)
                            {
                                return fallback(Some(format!(
                                    "Could not back up port saves in {} ({why}); sharing {} directly.",
                                    port_data_dir.display(),
                                    shared_saves.display()
                                )));
                            }
                            backed_up_port = true;
                        }
                    }
                    if let Err(err) = std::fs::remove_dir_all(&link_path) {
                        return fallback(Some(format!(
                            "Could not replace real folder {} ({err}); sharing {} directly.",
                            link_path.display(),
                            shared_saves.display()
                        )));
                    }
                }
                Ok(_) => {
                    return fallback(Some(format!(
                        "Unexpected file at {}; sharing {} directly.",
                        link_path.display(),
                        shared_saves.display()
                    )));
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    return fallback(Some(format!(
                        "Could not inspect {} ({err}); sharing {} directly.",
                        link_path.display(),
                        shared_saves.display()
                    )));
                }
            }

            if let Err(why) = create_junction(&link_path, &target_path) {
                return fallback(Some(format!(
                    "Could not create save junction {} -> {} ({why}); sharing {} directly.",
                    link_path.display(),
                    target_path.display(),
                    shared_saves.display()
                )));
            }
        }
    }

    PortDataDir {
        data_dir: port_data_dir.to_path_buf(),
        isolated: true,
        note: (!notes.is_empty()).then(|| notes.join(" ")),
    }
}

// ---------------------------------------------------------------------------
// Standalone-port save discovery and import.

/// A standalone port's data root that holds saves newer than `shared_saves`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandaloneSaves {
    pub source_name: String,
    pub data_dir: PathBuf,
    pub newest: SystemTime,
}

fn non_empty_path(value: Option<&OsStr>) -> Option<PathBuf> {
    let raw = value?;
    (!raw.to_string_lossy().trim().is_empty()).then(|| PathBuf::from(raw))
}

/// Default data directories where standalone ports store saves when launched
/// outside `emu-launcher`.
pub fn known_standalone_roots(
    local_app_data: Option<&OsStr>,
    roaming_app_data: Option<&OsStr>,
) -> Vec<(&'static str, PathBuf)> {
    let mut roots = Vec::new();
    if let Some(local) = non_empty_path(local_app_data) {
        roots.push(("Darner", local.join("darner").join("data")));
        roots.push(("jaxe", local.join("jaxe").join("data")));
        roots.push(("ReVIctory", local.join("revictory").join("data")));
    }
    if let Some(roaming) = non_empty_path(roaming_app_data) {
        roots.push(("GimzzyLarp", roaming.join("GimzzyLarp").join("data")));
        roots.push((
            "vodka-rdna",
            roaming.join("app.vglalala.vodka-rdna").join("data"),
        ));
    }
    roots
}

/// Returns every candidate whose newest save file is strictly newer than the
/// newest save in `shared_saves` (or any candidate with saves when `shared_saves`
/// has none), sorted newest first.
pub fn discover_newer_standalone(
    candidates: &[(&str, PathBuf)],
    shared_saves: &Path,
) -> Vec<StandaloneSaves> {
    let shared_newest = newest_save_time(shared_saves);
    let shared_canon = std::fs::canonicalize(shared_saves).ok();
    let mut found = Vec::new();
    for (name, dir) in candidates {
        if dir == shared_saves {
            continue;
        }
        if let (Some(a), Some(b)) = (shared_canon.as_ref(), std::fs::canonicalize(dir).ok())
            && a == &b
        {
            continue;
        }
        let Some(newest) = newest_save_time(dir) else {
            continue;
        };
        if shared_newest.is_none_or(|shared| newest > shared) {
            found.push(StandaloneSaves {
                source_name: (*name).to_string(),
                data_dir: dir.clone(),
                newest,
            });
        }
    }
    found.sort_by(|a, b| {
        b.newest
            .cmp(&a.newest)
            .then_with(|| a.source_name.cmp(&b.source_name))
    });
    found
}

/// Imports a discovered standalone port's saves into `shared_saves` after
/// backing up `shared_saves` first.
pub fn import_standalone(
    source: &StandaloneSaves,
    shared_saves: &Path,
    backups: &Path,
    stamp: &str,
    any_runner_running: bool,
) -> Result<Merge, String> {
    merge_newest(
        &source.data_dir,
        shared_saves,
        backups,
        stamp,
        any_runner_running,
    )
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

    #[test]
    fn title_ids_for_game_reads_config_and_existing_shared_hex_folders() {
        let dir = tempfile::tempdir().expect("tempdir");
        let game = dir.path().join("game");
        std::fs::create_dir_all(&game).expect("game dir");
        let game_exe = game.join("game_scarlett_master.exe");
        std::fs::write(&game_exe, b"MZ").expect("exe");
        std::fs::write(
            game.join("MicrosoftGame.Config"),
            "<Game><TitleId>7952987a</TitleId></Game>",
        )
        .expect("config");

        let shared = dir.path().join("shared");
        std::fs::create_dir_all(shared.join("00000000")).expect("00000000");
        std::fs::create_dir_all(shared.join("abcdef01")).expect("hex");
        std::fs::create_dir_all(shared.join("not-a-title")).expect("non-hex");
        std::fs::write(shared.join("7952987A.txt"), b"file").expect("not a dir");

        let ids = title_ids_for_game(Some(&game_exe), &shared);
        assert_eq!(ids, ["7952987A", "00000000", "ABCDEF01"]);

        // Without a game exe, still discovers existing 8-hex folders.
        let ids_no_game = title_ids_for_game(None, &shared);
        assert_eq!(ids_no_game, ["00000000", "ABCDEF01"]);
    }

    #[test]
    fn prepare_port_data_dir_falls_back_when_no_title_ids_are_known() {
        let dir = tempfile::tempdir().expect("tempdir");
        let port = dir.path().join("vodka").join("data");
        let shared = dir.path().join("shared");
        let backups = dir.path().join("backups");

        let res = prepare_port_data_dir(&port, &shared, &[], &backups, "20261212-160000");
        assert_eq!(
            res,
            PortDataDir {
                data_dir: shared.clone(),
                isolated: false,
                note: None,
            }
        );
        assert!(shared.is_dir());
    }

    #[test]
    fn prepare_port_data_dir_junctions_share_live_saves_and_isolate_settings() {
        let dir = tempfile::tempdir().expect("tempdir");
        let shared = dir.path().join("shared");
        let backups = dir.path().join("backups");
        let port_a = dir.path().join("vodka").join("data");
        let port_b = dir.path().join("darner").join("data");

        // Pre-seed 00000000 in shared so it is linked alongside 7952987A.
        std::fs::create_dir_all(shared.join("00000000").join("saves")).expect("00000000");

        let ids = vec!["7952987A".to_string()];
        let res_a = prepare_port_data_dir(&port_a, &shared, &ids, &backups, "20261212-160001");
        assert!(res_a.isolated, "{res_a:?}");
        assert_eq!(res_a.data_dir, port_a);
        assert_eq!(res_a.note, None);

        let res_b = prepare_port_data_dir(&port_b, &shared, &ids, &backups, "20261212-160002");
        assert!(res_b.isolated, "{res_b:?}");
        assert_eq!(res_b.data_dir, port_b);

        // Reparse points are created for 7952987A and 00000000.
        for port in [&port_a, &port_b] {
            for id in ["7952987A", "00000000"] {
                for sub in ["saves", "storage"] {
                    let link = port.join(id).join(sub);
                    let meta = std::fs::symlink_metadata(&link).expect("link meta");
                    assert!(is_reparse_point(&meta), "{}", link.display());
                    assert!(same_canonical_target(&link, &shared.join(id).join(sub)));
                }
            }
        }

        // Writing a save via port_a is immediately visible in shared and port_b.
        let save_rel = Path::new("7952987A/saves/0009000000000001/scid/SARC0000~1/v1/0");
        std::fs::create_dir_all(port_a.join(save_rel).parent().expect("parent")).expect("mkdir");
        std::fs::write(port_a.join(save_rel), b"save-bytes-v1").expect("write save");
        assert_eq!(
            std::fs::read(shared.join(save_rel)).expect("shared read"),
            b"save-bytes-v1"
        );
        assert_eq!(
            std::fs::read(port_b.join(save_rel)).expect("port_b read"),
            b"save-bytes-v1"
        );

        // Each port keeps its own settings.ini isolated.
        std::fs::write(port_a.join("7952987A").join("settings.ini"), b"upscaler = dlss\n")
            .expect("ini a");
        std::fs::write(port_b.join("7952987A").join("settings.ini"), b"upscaler = fsr\n")
            .expect("ini b");
        assert!(!shared.join("7952987A").join("settings.ini").exists());
        assert_eq!(
            std::fs::read(port_a.join("7952987A").join("settings.ini")).expect("read a"),
            b"upscaler = dlss\n"
        );
        assert_eq!(
            std::fs::read(port_b.join("7952987A").join("settings.ini")).expect("read b"),
            b"upscaler = fsr\n"
        );

        // Idempotent on repeated calls: saves and settings.ini remain intact.
        let again = prepare_port_data_dir(&port_a, &shared, &ids, &backups, "20261212-160003");
        assert_eq!(again, res_a);
        assert_eq!(
            std::fs::read(port_a.join(save_rel)).expect("after repeat"),
            b"save-bytes-v1"
        );
        assert_eq!(
            std::fs::read(port_a.join("7952987A").join("settings.ini")).expect("ini after repeat"),
            b"upscaler = dlss\n"
        );
    }

    #[test]
    fn prepare_port_data_dir_does_not_create_00000000_unless_present_or_requested() {
        let dir = tempfile::tempdir().expect("tempdir");
        let shared = dir.path().join("shared");
        let port = dir.path().join("vodka").join("data");
        let backups = dir.path().join("backups");

        let res = prepare_port_data_dir(
            &port,
            &shared,
            &["7952987A".to_string()],
            &backups,
            "20261212-160004",
        );
        assert!(res.isolated);
        assert!(port.join("7952987A").join("saves").is_dir());
        assert!(!shared.join("00000000").exists());
        assert!(!port.join("00000000").exists());
    }

    #[test]
    fn prepare_port_data_dir_merges_newer_real_saves_and_backs_up_older_port_saves() {
        // Case 1: port has newer real saves -> backs up shared ("link-merge"), mirrors to shared, junctions.
        let dir = tempfile::tempdir().expect("tempdir");
        let shared = dir.path().join("shared");
        let port = dir.path().join("vodka").join("data");
        let backups = dir.path().join("backups");

        put(
            &shared.join("7952987A").join("saves").join("v5").join("0"),
            b"older shared",
            9000,
        );
        put(
            &port.join("7952987A").join("saves").join("v6").join("0"),
            b"newer port",
            60,
        );
        std::fs::write(port.join("7952987A").join("settings.ini"), b"keep me").expect("ini");

        let res = prepare_port_data_dir(
            &port,
            &shared,
            &["7952987A".to_string()],
            &backups,
            "20261212-160005",
        );
        assert!(res.isolated);
        assert!(res.note.as_deref().is_some_and(|n| n.contains("Merged newer")));
        assert!(backups.join(backup_name("20261212-160005", "link-merge")).is_file());
        assert!(!shared.join("7952987A").join("saves").join("v5").exists());
        assert_eq!(
            std::fs::read(shared.join("7952987A").join("saves").join("v6").join("0"))
                .expect("merged"),
            b"newer port"
        );
        assert_eq!(
            std::fs::read(port.join("7952987A").join("settings.ini")).expect("ini kept"),
            b"keep me"
        );
        assert!(is_reparse_point(
            &std::fs::symlink_metadata(port.join("7952987A").join("saves")).expect("junction")
        ));

        // Case 2: shared is newer than another port's real dir -> backs up port ("port-local"), keeps shared, junctions.
        let port2 = dir.path().join("darner").join("data");
        put(
            &port2.join("7952987A").join("saves").join("v1").join("0"),
            b"older port2",
            20000,
        );
        let res2 = prepare_port_data_dir(
            &port2,
            &shared,
            &["7952987A".to_string()],
            &backups,
            "20261212-160006",
        );
        assert!(res2.isolated);
        assert!(backups.join(backup_name("20261212-160006", "port-local")).is_file());
        assert_eq!(
            std::fs::read(port2.join("7952987A").join("saves").join("v6").join("0"))
                .expect("sees shared"),
            b"newer port"
        );
        assert!(!port2.join("7952987A").join("saves").join("v1").exists());
    }

    #[test]
    fn standalone_discovery_and_import_find_and_merge_newer_saves() {
        let dir = tempfile::tempdir().expect("tempdir");
        let local = dir.path().join("LocalAppData");
        let roaming = dir.path().join("RoamingAppData");
        let roots = known_standalone_roots(Some(local.as_os_str()), Some(roaming.as_os_str()));
        assert_eq!(
            roots
                .iter()
                .map(|(name, _)| *name)
                .collect::<Vec<_>>(),
            ["Darner", "jaxe", "ReVIctory", "GimzzyLarp", "vodka-rdna"]
        );
        assert_eq!(roots[0].1, local.join("darner").join("data"));
        assert_eq!(roots[3].1, roaming.join("GimzzyLarp").join("data"));
        assert_eq!(roots[4].1, roaming.join("app.vglalala.vodka-rdna").join("data"));

        let shared = local.join("larp").join("data");
        let backups = dir.path().join("backups");
        put(
            &shared.join("7952987A").join("saves").join("s0"),
            b"shared-old",
            5000,
        );
        put(
            &roots[0].1.join("7952987A").join("saves").join("s1"),
            b"darner-newer",
            100,
        );
        put(
            &roots[1].1.join("7952987A").join("saves").join("s2"),
            b"jaxe-newest",
            20,
        );
        put(
            &roots[3].1.join("7952987A").join("saves").join("s3"),
            b"gimzzy-stale",
            9000,
        );

        let found = discover_newer_standalone(&roots, &shared);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].source_name, "jaxe");
        assert_eq!(found[1].source_name, "Darner");

        let merged = import_standalone(&found[0], &shared, &backups, "20261212-160010", false)
            .expect("import");
        assert!(matches!(merged, Merge::Merged { files: 1, backup: Some(_) }));
        assert_eq!(
            std::fs::read(shared.join("7952987A").join("saves").join("s2")).expect("imported"),
            b"jaxe-newest"
        );
        // After importing jaxe, neither Darner nor jaxe is newer than shared.
        assert!(discover_newer_standalone(&roots, &shared).is_empty());
    }

    #[test]
    fn prepare_port_data_dir_handles_spaces_in_paths_and_same_dir_guard() {
        let dir = tempfile::tempdir().expect("tempdir");
        let shared = dir.path().join("my shared saves");
        let port = dir.path().join("my port data");
        let backups = dir.path().join("my backups");

        // Same directory guard: never removes or junctions shared_saves onto itself.
        put(&shared.join("7952987A").join("saves").join("s0"), b"keep", 10);
        let same = prepare_port_data_dir(
            &shared,
            &shared,
            &["7952987A".to_string()],
            &backups,
            "20261212-161500",
        );
        assert_eq!(
            same,
            PortDataDir {
                data_dir: shared.clone(),
                isolated: false,
                note: None,
            }
        );
        assert!(!is_reparse_point(
            &std::fs::symlink_metadata(shared.join("7952987A").join("saves")).expect("meta")
        ));
        assert_eq!(
            std::fs::read(shared.join("7952987A").join("saves").join("s0")).expect("read"),
            b"keep"
        );

        // Spaces in both port_data_dir and shared_saves work cleanly with mklink /J.
        let spaced = prepare_port_data_dir(
            &port,
            &shared,
            &["7952987A".to_string()],
            &backups,
            "20261212-161501",
        );
        assert!(spaced.isolated, "{spaced:?}");
        assert_eq!(spaced.data_dir, port);
        assert!(is_reparse_point(
            &std::fs::symlink_metadata(port.join("7952987A").join("saves")).expect("link")
        ));
        assert_eq!(
            std::fs::read(port.join("7952987A").join("saves").join("s0")).expect("via junction"),
            b"keep"
        );
    }
}
