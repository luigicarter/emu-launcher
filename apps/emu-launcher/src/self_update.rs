//! The launcher updating itself from its own GitHub releases
//! (<https://github.com/luigicarter/emu-launcher/releases>): which release is
//! the newest, whether it is newer than this build, and how the running exe is
//! replaced (renamed aside, then the verified download renamed into place).
//! Everything slow runs on background threads; [`SelfUpdater::tick`] collects
//! it each frame. `emu-launcher --update` does the same without a window
//! ([`run_headless`]).
//!
//! The settings and everything else in `<Documents>\emu-launcher` are never
//! touched: only the exe changes.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use eframe::egui;
use serde::Deserialize;

use crate::larp_release::{self as release, Progress, ReleaseError, Stage};
use crate::style::{self, Tone};

/// The launcher's repository.
pub const LAUNCHER_REPO: &str = "luigicarter/emu-launcher";
/// GitHub's "latest release": the newest non-draft, non-prerelease one.
pub const LATEST_URL: &str =
    "https://api.github.com/repos/luigicarter/emu-launcher/releases/latest";
/// The releases page, for "Release notes".
pub const RELEASES_PAGE: &str = "https://github.com/luigicarter/emu-launcher/releases";
/// The one asset of a release the launcher updates from.
pub const ASSET_NAME: &str = "emu-launcher.exe";
/// This build's version.
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// How long a "nothing new" message stays.
const NOTE_SECONDS: u64 = 5;

// ---------------------------------------------------------------------------
// Errors.

/// Why a check or an update did not go through (text meant for the user).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    /// The network call, the download or its verification failed.
    Release(ReleaseError),
    /// The release has no `emu-launcher.exe` asset.
    NoAsset(String),
    /// The asset has no usable SHA-256 digest, so it cannot be verified.
    NoDigest(String),
    /// The exe's folder cannot be written to.
    NotWritable(String),
    /// The exe could not be replaced.
    Replace(String),
}

impl std::fmt::Display for UpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UpdateError::Release(error) => write!(f, "{error}"),
            UpdateError::NoAsset(tag) => {
                write!(f, "release {tag} has no {ASSET_NAME} to download")
            }
            UpdateError::NoDigest(tag) => write!(
                f,
                "GitHub lists no SHA-256 for {ASSET_NAME} of {tag}, so it cannot be verified; not updating"
            ),
            UpdateError::NotWritable(why) => write!(
                f,
                "cannot write next to emu-launcher.exe ({why}); move it into a folder you own, such as Documents\\emu-launcher"
            ),
            UpdateError::Replace(why) => write!(f, "could not replace emu-launcher.exe: {why}"),
        }
    }
}

impl std::error::Error for UpdateError {}

impl From<ReleaseError> for UpdateError {
    fn from(error: ReleaseError) -> Self {
        UpdateError::Release(error)
    }
}

// ---------------------------------------------------------------------------
// The latest release.

/// The newest launcher release's exe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LauncherRelease {
    pub tag: String,
    pub html_url: String,
    pub size: u64,
    pub url: String,
    /// The lower-case SHA-256 of the asset, from GitHub's digest.
    pub sha256: String,
}

impl LauncherRelease {
    /// The size in megabytes.
    pub fn size_mb(&self) -> u64 {
        self.size.div_ceil(1_000_000)
    }

    /// The tag without a leading `v` (`0.2.0`).
    pub fn version(&self) -> &str {
        self.tag.trim_start_matches(['v', 'V'])
    }
}

#[derive(Debug, Deserialize)]
struct RawAsset {
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawRelease {
    tag_name: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<RawAsset>,
}

/// The release in a `/releases/latest` answer. `None` for a draft or a
/// prerelease (GitHub does not send those there, but if one came it is not
/// offered). An asset named exactly `emu-launcher.exe` is required, with a
/// SHA-256 digest.
pub fn parse_latest(json: &str) -> Result<Option<LauncherRelease>, UpdateError> {
    let raw: RawRelease = serde_json::from_str(json)
        .map_err(|error| UpdateError::Release(ReleaseError::Parse(error.to_string())))?;
    if raw.draft || raw.prerelease {
        return Ok(None);
    }
    let asset = raw
        .assets
        .iter()
        .find(|asset| asset.name == ASSET_NAME)
        .ok_or_else(|| UpdateError::NoAsset(raw.tag_name.clone()))?;
    let sha256 = asset
        .digest
        .as_deref()
        .and_then(release::parse_digest)
        .ok_or_else(|| UpdateError::NoDigest(raw.tag_name.clone()))?;
    Ok(Some(LauncherRelease {
        tag: raw.tag_name,
        html_url: raw.html_url,
        size: asset.size,
        url: asset.browser_download_url.clone(),
        sha256,
    }))
}

/// Whether `tag` is a newer version than `current`.
pub fn is_newer(tag: &str, current: &str) -> bool {
    release::compare_versions(tag, current) == std::cmp::Ordering::Greater
}

/// What a check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    /// The repository has no (usable) release yet.
    NoReleases,
    /// The newest release is not newer than this build.
    UpToDate { tag: String },
    /// A newer release.
    Newer(LauncherRelease),
}

/// Sorts the newest release against `current`.
pub fn classify(latest: Option<LauncherRelease>, current: &str) -> Check {
    match latest {
        None => Check::NoReleases,
        Some(latest) if is_newer(&latest.tag, current) => Check::Newer(latest),
        Some(latest) => Check::UpToDate { tag: latest.tag },
    }
}

/// The `/releases/latest` body; `None` when there is no such release (404:
/// no releases yet, or the repository is not there).
pub fn fetch_latest_json() -> Result<Option<String>, UpdateError> {
    let agent = release::agent(Duration::from_secs(30));
    let mut response = agent
        .get(LATEST_URL)
        .header("User-Agent", release::user_agent())
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|error| UpdateError::Release(ReleaseError::Network(error.to_string())))?;
    let code = response.status().as_u16();
    if code == 404 {
        return Ok(None);
    }
    if code != 200 {
        let reset = response
            .headers()
            .get("x-ratelimit-reset")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        return Err(release::status_error(code, reset.as_deref()).into());
    }
    response
        .body_mut()
        .read_to_string()
        .map(Some)
        .map_err(|error| UpdateError::Release(ReleaseError::Network(error.to_string())))
}

/// Asks GitHub for the newest release and compares it with this build.
pub fn check(current: &str) -> Result<Check, UpdateError> {
    check_with(current, &fetch_latest_json)
}

/// [`check`] with the answer supplied.
pub fn check_with(
    current: &str,
    fetch: &dyn Fn() -> Result<Option<String>, UpdateError>,
) -> Result<Check, UpdateError> {
    match fetch()? {
        None => Ok(Check::NoReleases),
        Some(json) => Ok(classify(parse_latest(&json)?, current)),
    }
}

// ---------------------------------------------------------------------------
// Replacing the exe.

/// `<exe dir>\<exe file name>.download`: where the new exe is downloaded.
pub fn download_path(exe: &Path) -> PathBuf {
    let mut name = exe
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_else(|| ASSET_NAME.into());
    name.push(".download");
    exe.with_file_name(name)
}

/// `<stem>.old.exe` (`n` = 0) or `<stem>.old-<n>.exe` beside `exe`.
fn old_path(exe: &Path, n: u32) -> PathBuf {
    let stem = exe
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "emu-launcher".to_string());
    let name = if n == 0 {
        format!("{stem}.old.exe")
    } else {
        format!("{stem}.old-{n}.exe")
    };
    exe.with_file_name(name)
}

/// Whether the folder of `exe` can be written to (a file made and removed).
pub fn check_writable(exe: &Path) -> Result<(), UpdateError> {
    let probe = exe.with_file_name(".emu-launcher-write-test");
    match std::fs::File::create(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            Ok(())
        }
        Err(error) => Err(UpdateError::NotWritable(error.to_string())),
    }
}

/// A free name for the old exe: `<stem>.old.exe`, else (when that is taken
/// and cannot be deleted) `<stem>.old-<n>.exe`.
fn free_old_path(exe: &Path) -> Result<PathBuf, UpdateError> {
    for n in 0..100 {
        let candidate = old_path(exe, n);
        if !candidate.exists() || std::fs::remove_file(&candidate).is_ok() {
            return Ok(candidate);
        }
    }
    Err(UpdateError::Replace(
        "no free name for the old copy beside it".to_string(),
    ))
}

/// Puts `new` in place of `exe`: the (running) `exe` is renamed to
/// `<stem>.old.exe` in its folder, then `new` is renamed to `exe`'s path. When
/// the second rename fails the first is undone, so `exe` stays as it was.
/// Returns where the old exe went.
pub fn replace_exe(exe: &Path, new: &Path) -> Result<PathBuf, UpdateError> {
    let old = free_old_path(exe)?;
    std::fs::rename(exe, &old).map_err(|error| {
        UpdateError::Replace(format!("renaming the current exe aside: {error}"))
    })?;
    if let Err(error) = std::fs::rename(new, exe) {
        return Err(match std::fs::rename(&old, exe) {
            Ok(()) => UpdateError::Replace(format!(
                "putting the new exe in place: {error} (the old one is back)"
            )),
            Err(back) => UpdateError::Replace(format!(
                "putting the new exe in place: {error}; and the old one could not be put back: {back} (it is {})",
                old.display()
            )),
        });
    }
    Ok(old)
}

/// Whether `name` is an old copy of an exe called `stem`: `<stem>.old.exe` or
/// `<stem>.old-<digits>.exe`, in any case.
fn is_old_copy(name: &str, stem: &str) -> bool {
    let (name, stem) = (name.to_lowercase(), stem.to_lowercase());
    let Some(rest) = name.strip_prefix(&stem) else {
        return false;
    };
    let Some(rest) = rest.strip_prefix(".old") else {
        return false;
    };
    let Some(middle) = rest.strip_suffix(".exe") else {
        return false;
    };
    match middle.strip_prefix('-') {
        None => middle.is_empty(),
        Some(digits) => !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()),
    }
}

/// Deletes the old copies beside `exe` (never `exe` itself). Returns how many
/// could not be deleted (still in use).
pub fn cleanup_old(exe: &Path) -> usize {
    let (Some(dir), Some(stem)) = (exe.parent(), exe.file_stem()) else {
        return 0;
    };
    let stem = stem.to_string_lossy().into_owned();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut left = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path == exe || !is_old_copy(&name, &stem) || !path.is_file() {
            continue;
        }
        if std::fs::remove_file(&path).is_err() {
            left += 1;
        }
    }
    left
}

/// [`cleanup_old`] on a thread, retried for a few seconds (the process that
/// was updated may still be exiting). Best effort; nothing is reported.
pub fn spawn_cleanup(exe: PathBuf) {
    let _ = std::thread::Builder::new()
        .name("emu-update-cleanup".into())
        .spawn(move || {
            for _ in 0..10 {
                if cleanup_old(&exe) == 0 {
                    return;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        });
}

/// Starts `exe` again (no arguments, detached, no console window).
pub fn restart(exe: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    std::process::Command::new(exe)
        .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .map(|_child| ())
}

/// Downloads `release` next to `exe` (verified) and swaps it in. Returns where
/// the old exe went.
pub fn update_exe(
    release: &LauncherRelease,
    exe: &Path,
    progress: &Progress,
) -> Result<PathBuf, UpdateError> {
    update_exe_with(release, exe, progress, &download_to)
}

/// [`update_exe`] with the download supplied: `download(release, dest,
/// progress)` writes the verified exe to `dest`.
pub fn update_exe_with(
    release: &LauncherRelease,
    exe: &Path,
    progress: &Progress,
    download: &dyn Fn(&LauncherRelease, &Path, &Progress) -> Result<(), UpdateError>,
) -> Result<PathBuf, UpdateError> {
    check_writable(exe)?;
    let dest = download_path(exe);
    if let Err(error) = download(release, &dest, progress) {
        let _ = std::fs::remove_file(&dest);
        return Err(error);
    }
    match replace_exe(exe, &dest) {
        Ok(old) => Ok(old),
        Err(error) => {
            let _ = std::fs::remove_file(&dest);
            Err(error)
        }
    }
}

/// Downloads the release's exe to `dest` and checks its SHA-256.
fn download_to(
    release: &LauncherRelease,
    dest: &Path,
    progress: &Progress,
) -> Result<(), UpdateError> {
    let agent = release::agent(Duration::from_secs(30 * 60));
    let mut response = agent
        .get(&release.url)
        .header("User-Agent", release::user_agent())
        .call()
        .map_err(|error| UpdateError::Release(ReleaseError::Network(error.to_string())))?;
    let code = response.status().as_u16();
    if code != 200 {
        return Err(release::status_error(code, None).into());
    }
    let total = response
        .headers()
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
        .unwrap_or(release.size);
    let mut reader = response.body_mut().as_reader();
    release::stream_to_file(&mut reader, total, dest, &release.sha256, progress)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Without a window.

/// What `--update` writes where.
pub struct HeadlessEnv {
    /// The exe to update (the running one).
    pub exe: PathBuf,
    pub log_path: PathBuf,
}

/// `emu-launcher --update`: checks and, when a newer release exists, updates
/// the exe (no restart), writing the steps to `env.log_path`. Exit code: 0 for
/// updated, up to date or no releases yet; 1 for a failure.
pub fn run_headless(
    env: &HeadlessEnv,
    current: &str,
    fetch: &dyn Fn() -> Result<Option<String>, UpdateError>,
    download: &dyn Fn(&LauncherRelease, &Path, &Progress) -> Result<(), UpdateError>,
) -> i32 {
    use std::io::Write;
    if let Some(dir) = env.log_path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut file = std::fs::File::create(&env.log_path).ok();
    let mut write = |line: &str| {
        if let Some(file) = file.as_mut() {
            let _ = writeln!(file, "{line}");
        }
    };
    write(&format!("emu launcher {current} --update"));
    write(&format!("exe: {}", env.exe.display()));
    let found = match check_with(current, fetch) {
        Ok(found) => found,
        Err(error) => {
            write(&format!("failed: {error}"));
            return 1;
        }
    };
    match found {
        Check::NoReleases => {
            write("no launcher releases yet");
            0
        }
        Check::UpToDate { tag } => {
            write(&format!(
                "up to date: emu launcher {current} (latest release {tag})"
            ));
            0
        }
        Check::Newer(latest) => {
            write(&format!(
                "newer release {} ({} MB), downloading {ASSET_NAME}",
                latest.tag,
                latest.size_mb()
            ));
            match update_exe_with(&latest, &env.exe, &Progress::default(), download) {
                Ok(old) => {
                    write("verified: the SHA-256 is the one GitHub lists");
                    write(&format!(
                        "ok: updated {current} -> {} (the old copy is {}, removed at the next start)",
                        latest.version(),
                        old.display()
                    ));
                    0
                }
                Err(error) => {
                    write(&format!("failed: {error}"));
                    1
                }
            }
        }
    }
}

/// The real thing: asks GitHub, downloads from GitHub.
pub fn run_headless_for_real(env: &HeadlessEnv) -> i32 {
    run_headless(env, CURRENT_VERSION, &fetch_latest_json, &download_to)
}

// ---------------------------------------------------------------------------
// The window's part.

/// A line under the top bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub text: String,
    pub tone: Tone,
    /// Goes away by itself after a few seconds (a good-news line).
    pub fades: bool,
    pub shown: Instant,
}

/// One update running on a thread.
struct Run {
    progress: Arc<Progress>,
    rx: Receiver<Result<PathBuf, UpdateError>>,
}

/// What the window keeps for the launcher's own update.
pub struct SelfUpdater {
    /// The exe path as the process started (the running exe is renamed
    /// during an update, so this is read once).
    exe: PathBuf,
    /// The newest release when it is newer than this build.
    pub available: Option<LauncherRelease>,
    checking: Option<(bool, Receiver<Result<Check, UpdateError>>)>,
    run: Option<Run>,
    pub note: Option<Note>,
    restart: bool,
}

impl SelfUpdater {
    pub fn new(exe: PathBuf) -> SelfUpdater {
        SelfUpdater {
            exe,
            available: None,
            checking: None,
            run: None,
            note: None,
            restart: false,
        }
    }

    pub fn checking(&self) -> bool {
        self.checking.is_some()
    }

    /// The running update's stage and byte counts, for a progress line.
    pub fn progress(&self) -> Option<(Stage, u64, u64)> {
        let run = self.run.as_ref()?;
        let (done, total) = run.progress.counts();
        Some((run.progress.stage(), done, total))
    }

    pub fn updating(&self) -> bool {
        self.run.is_some()
    }

    /// Asks GitHub on a thread. A `manual` check says so when there is
    /// nothing new, and shows its failure; the automatic one at start is
    /// quiet about both.
    pub fn start_check(&mut self, manual: bool) {
        if self.checking.is_some() || self.run.is_some() {
            return;
        }
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(check(CURRENT_VERSION));
        });
        self.checking = Some((manual, rx));
    }

    /// Starts the update to the release found, when there is one.
    pub fn start_update(&mut self) {
        if self.run.is_some() || self.checking.is_some() {
            return;
        }
        let Some(latest) = self.available.clone() else {
            return;
        };
        let progress = Arc::new(Progress::default());
        let (tx, rx) = channel();
        {
            let (progress, exe) = (progress.clone(), self.exe.clone());
            std::thread::spawn(move || {
                let _ = tx.send(update_exe(&latest, &exe, &progress));
            });
        }
        self.note = None;
        self.run = Some(Run { progress, rx });
    }

    fn say(&mut self, text: impl Into<String>, tone: Tone, fades: bool) {
        self.note = Some(Note {
            text: text.into(),
            tone,
            fades,
            shown: Instant::now(),
        });
    }

    /// Takes in a finished check.
    fn finish_check(&mut self, manual: bool, result: Result<Check, UpdateError>) {
        match result {
            Ok(Check::Newer(latest)) => {
                self.available = Some(latest);
                if manual {
                    self.note = None;
                }
            }
            Ok(Check::UpToDate { .. }) => {
                self.available = None;
                if manual {
                    self.say("emu launcher is up to date", Tone::Good, true);
                }
            }
            Ok(Check::NoReleases) => {
                self.available = None;
                if manual {
                    self.say("No launcher releases yet", Tone::Muted, true);
                }
            }
            Err(error) => {
                if manual {
                    match &error {
                        // GitHub could not be reached or gave nothing usable:
                        // one calm line, whatever the cause.
                        UpdateError::Release(why)
                            if crate::larp_install::calm_error(why)
                                == crate::larp_install::UNREACHABLE =>
                        {
                            self.say(crate::larp_install::UNREACHABLE_GITHUB, Tone::Muted, false);
                        }
                        other => {
                            self.say(format!("Update check failed: {other}"), Tone::Bad, false);
                        }
                    }
                }
            }
        }
    }

    /// Collects finished work; returns true once an update has been put in
    /// place and the window should restart into it ([`restart`], then close).
    pub fn tick(&mut self) -> bool {
        if let Some((manual, rx)) = &self.checking {
            let manual = *manual;
            match rx.try_recv() {
                Ok(result) => {
                    self.checking = None;
                    self.finish_check(manual, result);
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.checking = None,
            }
        }
        if let Some(run) = &self.run {
            match run.rx.try_recv() {
                Ok(Ok(_old)) => {
                    self.run = None;
                    self.available = None;
                    self.restart = true;
                }
                Ok(Err(error)) => {
                    self.run = None;
                    self.say(format!("Update failed: {error}"), Tone::Bad, false);
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.run = None,
            }
        }
        if let Some(note) = &self.note
            && note.fades
            && note.shown.elapsed() >= Duration::from_secs(NOTE_SECONDS)
        {
            self.note = None;
        }
        std::mem::take(&mut self.restart)
    }

    /// Starts the new exe (the path the process started from). Returns
    /// whether it started; a failure is shown as a note.
    pub fn restart_into_new(&mut self) -> bool {
        match restart(&self.exe) {
            Ok(()) => true,
            Err(error) => {
                self.say(
                    format!("Updated, but the new version did not start ({error}); start it again by hand"),
                    Tone::Warn,
                    false,
                );
                false
            }
        }
    }

    /// Repaints are wanted while something runs or a note fades.
    pub fn busy(&self) -> bool {
        self.checking.is_some()
            || self.run.is_some()
            || self.note.as_ref().is_some_and(|note| note.fades)
    }

    pub fn dismiss(&mut self) {
        self.note = None;
    }
}

/// "Update to v0.2.0".
pub fn update_button_text(latest: &LauncherRelease) -> String {
    format!("Update to {}", latest.tag)
}

/// "Updating… 3 / 12 MB".
pub fn progress_text(done: u64, total: u64) -> String {
    format!(
        "Updating… {} / {} MB",
        done / 1_000_000,
        total.div_ceil(1_000_000)
    )
}

fn open_in_explorer(target: impl AsRef<std::ffi::OsStr>) {
    let _ = std::process::Command::new("explorer").arg(target).spawn();
}

/// The right end of the top bar: the update button (or the progress of the
/// update) and the version menu, drawn right to left (the version chip ends
/// up left of the button). Call inside a right-to-left layout, before the GPU
/// chip.
pub fn top_bar_controls(ui: &mut egui::Ui, updater: &mut SelfUpdater) {
    if let Some(run) = &updater.run {
        let (done, total) = run.progress.counts();
        let text = match run.progress.stage() {
            Stage::Verifying => "Verifying…".to_string(),
            Stage::Done => "Restarting…".to_string(),
            _ => progress_text(done, total),
        };
        ui.add(egui::Spinner::new().size(14.0));
        ui.label(
            egui::RichText::new(text)
                .size(style::size::SMALL)
                .color(style::ACCENT),
        );
    } else if let Some(latest) = updater.available.clone() {
        let enabled = !updater.checking();
        let response = ui
            .add_enabled_ui(enabled, |ui| {
                style::button(
                    ui,
                    style::ButtonKind::Primary,
                    &update_button_text(&latest),
                    egui::vec2(0.0, 0.0),
                    true,
                    Some(style::glyph::DOWNLOAD),
                )
            })
            .inner
            .on_hover_text(format!(
                "Download emu launcher {} ({} MB) and restart into it; your settings are kept",
                latest.tag,
                latest.size_mb()
            ));
        if response.clicked() {
            updater.start_update();
        }
    }
    if updater.checking() {
        ui.add(egui::Spinner::new().size(14.0));
    }
    version_menu(ui, updater);
}

/// The version chip; clicking it opens the menu.
fn version_menu(ui: &mut egui::Ui, updater: &mut SelfUpdater) {
    let text = format!("v{CURRENT_VERSION}");
    let font = egui::FontId::new(style::size::SMALL, egui::FontFamily::Proportional);
    let galley = ui
        .painter()
        .layout_no_wrap(text.clone(), font, style::MUTED);
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(galley.size().x + 28.0, 24.0),
        egui::Sense::click(),
    );
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
    let fill = if open || response.hovered() {
        egui::Color32::from_rgb(0x28, 0x30, 0x44)
    } else {
        style::RAISED
    };
    ui.painter()
        .rect_filled(rect, egui::CornerRadius::same(12), fill);
    let color = if response.hovered() || open {
        style::TEXT
    } else {
        style::MUTED
    };
    let galley = ui.painter().layout_no_wrap(
        text,
        egui::FontId::new(style::size::SMALL, egui::FontFamily::Proportional),
        color,
    );
    let pos = egui::pos2(
        rect.center().x - galley.size().x / 2.0,
        rect.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(pos, galley, color);
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    egui::Popup::menu(&response).show(|ui| {
        ui.set_min_width(210.0);
        if ui
            .add_enabled(
                !updater.checking() && !updater.updating(),
                egui::Button::new("Check for updates"),
            )
            .clicked()
        {
            updater.start_check(true);
            ui.close();
        }
        if ui.button("Release notes").clicked() {
            open_in_explorer(RELEASES_PAGE);
            ui.close();
        }
        if ui.button("Open the emu-launcher folder").clicked() {
            let base = crate::settings::base_dir();
            let _ = std::fs::create_dir_all(&base);
            open_in_explorer(base);
            ui.close();
        }
    });
}

/// The short line under the top bar (errors stay until dismissed).
pub fn note_line(ui: &mut egui::Ui, updater: &mut SelfUpdater) {
    let Some(note) = updater.note.clone() else {
        return;
    };
    ui.add_space(4.0);
    if style::banner(ui, note.tone, &note.text, Some("Dismiss")) {
        updater.dismiss();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    fn latest_json(extra_asset: bool, digest: Option<&str>, flags: (bool, bool)) -> String {
        let digest = digest
            .map(|d| format!(r#","digest":"{d}""#))
            .unwrap_or_default();
        let other = if extra_asset {
            r#"{"name":"emu-launcher.pdb","size":5,"browser_download_url":"https://example.invalid/pdb","digest":"sha256:1111111111111111111111111111111111111111111111111111111111111111"},"#
        } else {
            ""
        };
        format!(
            r#"{{"tag_name":"v0.2.0","draft":{},"prerelease":{},"html_url":"https://example.invalid/r",
            "assets":[{other}{{"name":"emu-launcher.exe","size":12000001,
            "browser_download_url":"https://example.invalid/emu-launcher.exe"{digest}}}]}}"#,
            flags.0, flags.1
        )
    }

    fn release(tag: &str) -> LauncherRelease {
        LauncherRelease {
            tag: tag.into(),
            html_url: String::new(),
            size: 3,
            url: "https://example.invalid/x".into(),
            sha256: "0".repeat(64),
        }
    }

    // -- the latest release -------------------------------------------------

    #[test]
    fn the_exe_asset_and_its_digest_are_read_from_the_latest_release() {
        let digest = format!("sha256:{}", "AB".repeat(32));
        let found = parse_latest(&latest_json(true, Some(&digest), (false, false)))
            .expect("parsed")
            .expect("a release");
        assert_eq!(found.tag, "v0.2.0");
        assert_eq!(found.version(), "0.2.0");
        assert_eq!(found.url, "https://example.invalid/emu-launcher.exe");
        assert_eq!(found.sha256, "ab".repeat(32), "lower-cased");
        assert_eq!(found.size, 12_000_001);
        assert_eq!(found.size_mb(), 13);
        assert_eq!(found.html_url, "https://example.invalid/r");
    }

    #[test]
    fn a_release_without_the_asset_or_its_digest_is_refused() {
        let no_asset = r#"{"tag_name":"v0.2.0","assets":[{"name":"other.zip","size":1,"browser_download_url":"x"}]}"#;
        assert_eq!(
            parse_latest(no_asset),
            Err(UpdateError::NoAsset("v0.2.0".into()))
        );
        assert_eq!(
            parse_latest(&latest_json(false, None, (false, false))),
            Err(UpdateError::NoDigest("v0.2.0".into()))
        );
        // A digest that is not sha256:<64 hex> is no digest.
        for bad in ["sha1:abc", "sha256:xyz", "sha256:abcd"] {
            assert_eq!(
                parse_latest(&latest_json(false, Some(bad), (false, false))),
                Err(UpdateError::NoDigest("v0.2.0".into())),
                "{bad}"
            );
        }
        assert!(matches!(
            parse_latest("not json"),
            Err(UpdateError::Release(ReleaseError::Parse(_)))
        ));
        // The messages say what to do.
        assert!(
            UpdateError::NoDigest("v0.2.0".into())
                .to_string()
                .contains("cannot be verified")
        );
    }

    #[test]
    fn a_draft_or_a_prerelease_is_not_offered() {
        let digest = format!("sha256:{}", "a".repeat(64));
        for flags in [(true, false), (false, true), (true, true)] {
            assert_eq!(
                parse_latest(&latest_json(false, Some(&digest), flags)),
                Ok(None),
                "{flags:?}"
            );
        }
    }

    #[test]
    fn newer_means_a_greater_version_than_this_build() {
        assert!(is_newer("v0.2.0", "0.1.0"));
        assert!(is_newer("v0.1.1", "0.1.0"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(is_newer("v0.10.0", "0.9.0"), "numbers, not text");
        assert!(!is_newer("v0.1.0", "0.1.0"), "equal");
        assert!(!is_newer("v0.0.9", "0.1.0"), "older");
        assert!(!is_newer("0.1.0", "v0.1.0"));
        let rel = release("v0.2.0");
        assert_eq!(classify(None, "0.1.0"), Check::NoReleases);
        assert_eq!(
            classify(Some(rel.clone()), "0.1.0"),
            Check::Newer(rel.clone())
        );
        assert_eq!(
            classify(Some(rel.clone()), "0.2.0"),
            Check::UpToDate {
                tag: "v0.2.0".into()
            }
        );
        assert_eq!(
            classify(Some(rel), "0.3.0"),
            Check::UpToDate {
                tag: "v0.2.0".into()
            }
        );
    }

    #[test]
    fn a_check_with_no_release_page_is_calm() {
        assert_eq!(check_with("0.1.0", &|| Ok(None)), Ok(Check::NoReleases));
        let digest = format!("sha256:{}", "a".repeat(64));
        let json = latest_json(false, Some(&digest), (false, false));
        assert!(matches!(
            check_with("0.1.0", &|| Ok(Some(json.clone()))),
            Ok(Check::Newer(_))
        ));
        assert_eq!(
            check_with("0.1.0", &|| Err(UpdateError::Release(ReleaseError::Http(
                500
            )))),
            Err(UpdateError::Release(ReleaseError::Http(500)))
        );
    }

    // -- replacing the exe --------------------------------------------------

    fn exe_in(dir: &Path, bytes: &[u8]) -> PathBuf {
        let exe = dir.join("emu-launcher.exe");
        std::fs::write(&exe, bytes).expect("an exe");
        exe
    }

    #[test]
    fn the_download_goes_beside_the_exe() {
        assert_eq!(
            download_path(Path::new(r"D:\Tools\emu-launcher.exe")),
            PathBuf::from(r"D:\Tools\emu-launcher.exe.download")
        );
        assert_eq!(
            download_path(Path::new(r"D:\Tools\my launcher.exe")),
            PathBuf::from(r"D:\Tools\my launcher.exe.download")
        );
    }

    #[test]
    fn replacing_puts_the_new_bytes_in_place_and_keeps_the_old_copy() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let exe = exe_in(dir.path(), b"old bytes");
        let new = download_path(&exe);
        std::fs::write(&new, b"new bytes").expect("download");
        let old = replace_exe(&exe, &new).expect("replaced");
        assert_eq!(old, dir.path().join("emu-launcher.old.exe"));
        assert_eq!(std::fs::read(&exe).expect("exe"), b"new bytes");
        assert_eq!(std::fs::read(&old).expect("old"), b"old bytes");
        assert!(!new.exists(), "the download was moved");
        // A leftover that can be deleted is replaced by the next old copy.
        let new = download_path(&exe);
        std::fs::write(&new, b"newer").expect("download");
        let old2 = replace_exe(&exe, &new).expect("replaced again");
        assert_eq!(old2, old, "the same name again");
        assert_eq!(std::fs::read(&old2).expect("old"), b"new bytes");
        assert_eq!(std::fs::read(&exe).expect("exe"), b"newer");
    }

    #[test]
    fn a_failed_second_rename_puts_the_original_back() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let exe = exe_in(dir.path(), b"old bytes");
        let missing = download_path(&exe); // never written
        let error = replace_exe(&exe, &missing).expect_err("must fail");
        assert!(error.to_string().contains("the old one is back"), "{error}");
        assert_eq!(std::fs::read(&exe).expect("exe"), b"old bytes");
        assert!(!dir.path().join("emu-launcher.old.exe").exists());
    }

    #[test]
    fn an_old_name_that_cannot_be_deleted_falls_back_to_a_numbered_one() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let exe = exe_in(dir.path(), b"old bytes");
        let taken = dir.path().join("emu-launcher.old.exe");
        std::fs::write(&taken, b"locked").expect("a leftover");
        // Held open without sharing: it cannot be deleted.
        let _held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&taken)
            .expect("held");
        assert!(std::fs::remove_file(&taken).is_err(), "really locked");
        let new = download_path(&exe);
        std::fs::write(&new, b"new bytes").expect("download");
        let old = replace_exe(&exe, &new).expect("replaced");
        assert_eq!(old, dir.path().join("emu-launcher.old-1.exe"));
        assert_eq!(std::fs::read(&exe).expect("exe"), b"new bytes");
        assert_eq!(std::fs::read(&old).expect("old"), b"old bytes");
    }

    #[test]
    fn cleanup_removes_the_old_copies_and_only_those() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let exe = exe_in(dir.path(), b"current");
        for name in [
            "emu-launcher.old.exe",
            "emu-launcher.old-1.exe",
            "emu-launcher.old-12.exe",
            "EMU-LAUNCHER.OLD.EXE.bak", // not an exe copy
            "emu-launcher.older.exe",
            "emu-launcher.old-a.exe",
            "emu-launcher.old-.exe",
            "other.old.exe",
            "emu-launcher.exe.download",
        ] {
            std::fs::write(dir.path().join(name), b"x").expect("a file");
        }
        assert_eq!(cleanup_old(&exe), 0);
        let mut left: Vec<String> = std::fs::read_dir(dir.path())
            .expect("dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                "EMU-LAUNCHER.OLD.EXE.bak",
                "emu-launcher.exe",
                "emu-launcher.exe.download",
                "emu-launcher.old-.exe",
                "emu-launcher.old-a.exe",
                "emu-launcher.older.exe",
                "other.old.exe",
            ]
        );
        assert_eq!(std::fs::read(&exe).expect("exe"), b"current");
        // The case of the name does not matter, a copy in use is counted.
        let upper = dir.path().join("Emu-Launcher.Old.EXE");
        std::fs::write(&upper, b"x").expect("a file");
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&upper)
            .expect("held");
        assert_eq!(cleanup_old(&exe), 1, "still in use");
        drop(held);
        assert_eq!(cleanup_old(&exe), 0);
        assert!(!upper.exists());
    }

    #[test]
    fn cleanup_never_deletes_the_running_exe_even_if_it_is_named_like_an_old_copy() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let exe = dir.path().join("emu-launcher.old.exe");
        std::fs::write(&exe, b"current").expect("exe");
        assert_eq!(cleanup_old(&exe), 0);
        assert!(exe.exists());
    }

    #[test]
    fn an_unwritable_folder_is_a_clear_error() {
        let dir = tempfile::tempdir().expect("a temp dir");
        // The folder does not exist: nothing can be created in it.
        let exe = dir.path().join("gone").join("emu-launcher.exe");
        let error = check_writable(&exe).expect_err("not writable");
        let text = error.to_string();
        assert!(
            text.contains("cannot write next to emu-launcher.exe"),
            "{text}"
        );
        assert!(text.contains("Documents\\emu-launcher"), "{text}");
        let writable = exe_in(dir.path(), b"x");
        assert_eq!(check_writable(&writable), Ok(()));
        assert!(
            !dir.path().join(".emu-launcher-write-test").exists(),
            "the probe is removed"
        );
    }

    #[test]
    fn update_exe_downloads_then_swaps_and_cleans_a_failed_download() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let exe = exe_in(dir.path(), b"old bytes");
        let latest = release("v0.2.0");
        let ok = |_: &LauncherRelease, dest: &Path, _: &Progress| {
            std::fs::write(dest, b"new bytes").map_err(|e| UpdateError::Replace(e.to_string()))
        };
        let old = update_exe_with(&latest, &exe, &Progress::default(), &ok).expect("updated");
        assert_eq!(std::fs::read(&exe).expect("exe"), b"new bytes");
        assert_eq!(std::fs::read(old).expect("old"), b"old bytes");
        assert!(!download_path(&exe).exists());
        // A download that fails (a digest mismatch) leaves the exe alone and
        // no half-downloaded file.
        let bad = |_: &LauncherRelease, dest: &Path, _: &Progress| {
            std::fs::write(dest, b"junk").map_err(|e| UpdateError::Replace(e.to_string()))?;
            Err(UpdateError::Release(ReleaseError::DigestMismatch {
                expected: "a".into(),
                got: "b".into(),
            }))
        };
        let error = update_exe_with(&latest, &exe, &Progress::default(), &bad).expect_err("fails");
        assert!(
            error.to_string().contains("not the expected file"),
            "{error}"
        );
        assert_eq!(std::fs::read(&exe).expect("exe"), b"new bytes");
        assert!(!download_path(&exe).exists());
    }

    // -- headless -----------------------------------------------------------

    fn headless(dir: &Path) -> HeadlessEnv {
        HeadlessEnv {
            exe: exe_in(dir, b"old bytes"),
            log_path: dir.join("logs").join("launcher").join("update-test.log"),
        }
    }

    fn no_download(_: &LauncherRelease, _: &Path, _: &Progress) -> Result<(), UpdateError> {
        panic!("nothing should be downloaded");
    }

    #[test]
    fn headless_no_releases_yet_is_exit_zero_with_its_line() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let env = headless(dir.path());
        assert_eq!(run_headless(&env, "0.1.0", &|| Ok(None), &no_download), 0);
        let log = std::fs::read_to_string(&env.log_path).expect("the log");
        assert!(log.contains("--update"), "{log}");
        assert!(log.contains("no launcher releases yet"), "{log}");
        assert_eq!(std::fs::read(&env.exe).expect("exe"), b"old bytes");
    }

    #[test]
    fn headless_up_to_date_and_failures() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let env = headless(dir.path());
        let digest = format!("sha256:{}", "a".repeat(64));
        let json = latest_json(false, Some(&digest), (false, false));
        let same = || Ok(Some(json.clone()));
        assert_eq!(run_headless(&env, "0.2.0", &same, &no_download), 0);
        assert!(
            std::fs::read_to_string(&env.log_path)
                .expect("log")
                .contains("up to date")
        );
        let down = || {
            Err(UpdateError::Release(ReleaseError::Network(
                "offline".into(),
            )))
        };
        assert_eq!(run_headless(&env, "0.1.0", &down, &no_download), 1);
        assert!(
            std::fs::read_to_string(&env.log_path)
                .expect("log")
                .contains("failed: could not reach GitHub: offline")
        );
        // No digest: refused, exit 1.
        let bare = latest_json(false, None, (false, false));
        assert_eq!(
            run_headless(&env, "0.1.0", &|| Ok(Some(bare.clone())), &no_download),
            1
        );
        assert!(
            std::fs::read_to_string(&env.log_path)
                .expect("log")
                .contains("cannot be verified")
        );
    }

    #[test]
    fn headless_updates_the_exe_when_a_newer_release_exists() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let env = headless(dir.path());
        let digest = format!("sha256:{}", "a".repeat(64));
        let json = latest_json(false, Some(&digest), (false, false));
        let write_new = |release: &LauncherRelease, dest: &Path, _: &Progress| {
            assert_eq!(release.sha256, "a".repeat(64));
            std::fs::write(dest, b"new bytes").map_err(|e| UpdateError::Replace(e.to_string()))
        };
        assert_eq!(
            run_headless(&env, "0.1.0", &|| Ok(Some(json.clone())), &write_new),
            0
        );
        assert_eq!(std::fs::read(&env.exe).expect("exe"), b"new bytes");
        let log = std::fs::read_to_string(&env.log_path).expect("log");
        assert!(log.contains("newer release v0.2.0"), "{log}");
        assert!(log.contains("ok: updated 0.1.0 -> 0.2.0"), "{log}");
        assert!(dir.path().join("emu-launcher.old.exe").is_file());
    }

    // -- the window's state -------------------------------------------------

    fn updater() -> SelfUpdater {
        SelfUpdater::new(PathBuf::from(r"D:\Tools\emu-launcher.exe"))
    }

    #[test]
    fn a_manual_check_says_up_to_date_or_no_releases_and_the_quiet_one_does_not() {
        let mut state = updater();
        state.finish_check(
            false,
            Ok(Check::UpToDate {
                tag: "v0.1.0".into(),
            }),
        );
        assert_eq!(state.note, None, "the check at start is quiet");
        state.finish_check(
            true,
            Ok(Check::UpToDate {
                tag: "v0.1.0".into(),
            }),
        );
        let note = state.note.clone().expect("a note");
        assert_eq!(note.text, "emu launcher is up to date");
        assert!(note.fades);
        state.finish_check(true, Ok(Check::NoReleases));
        assert_eq!(
            state.note.as_ref().map(|n| n.text.as_str()),
            Some("No launcher releases yet")
        );
        // An old note fades away on its own.
        state.note.as_mut().expect("note").shown -= Duration::from_secs(NOTE_SECONDS + 1);
        assert!(!state.tick());
        assert_eq!(state.note, None);
    }

    #[test]
    fn a_newer_release_is_offered_and_errors_stay_until_dismissed() {
        let mut state = updater();
        state.finish_check(false, Ok(Check::Newer(release("v0.2.0"))));
        assert_eq!(
            state.available.as_ref().map(|r| r.tag.as_str()),
            Some("v0.2.0")
        );
        assert_eq!(update_button_text(&release("v0.2.0")), "Update to v0.2.0");
        // The quiet check hides its failure; a manual one shows it.
        state.finish_check(false, Err(UpdateError::Release(ReleaseError::Http(500))));
        assert_eq!(state.note, None);
        state.finish_check(true, Err(UpdateError::Release(ReleaseError::Http(500))));
        let note = state.note.clone().expect("a note");
        assert_eq!(note.text, "Couldn't reach GitHub; try again later.");
        assert!(!note.fades);
        // Every way of not reaching GitHub reads the same; a release without
        // its exe still says what is wrong.
        for error in [
            ReleaseError::Network("dns".into()),
            ReleaseError::RateLimited("soon".into()),
            ReleaseError::Http(404),
            ReleaseError::Parse("x".into()),
        ] {
            state.finish_check(true, Err(UpdateError::Release(error)));
            assert_eq!(
                state.note.as_ref().map(|n| n.text.as_str()),
                Some("Couldn't reach GitHub; try again later.")
            );
        }
        state.finish_check(true, Err(UpdateError::NoAsset("v0.3.0".into())));
        assert!(
            state
                .note
                .as_ref()
                .is_some_and(|n| n.text.starts_with("Update check failed: "))
        );
        state.finish_check(true, Err(UpdateError::Release(ReleaseError::Http(500))));
        state.note.as_mut().expect("note").shown -= Duration::from_secs(60);
        state.tick();
        assert!(state.note.is_some(), "errors do not fade");
        state.dismiss();
        assert_eq!(state.note, None);
        // Up to date again clears the offer.
        state.finish_check(
            true,
            Ok(Check::UpToDate {
                tag: "v0.2.0".into(),
            }),
        );
        assert_eq!(state.available, None);
    }

    #[test]
    fn a_finished_update_asks_for_one_restart_and_a_failed_one_is_shown() {
        let mut state = updater();
        state.available = Some(release("v0.2.0"));
        let (tx, rx) = channel();
        tx.send(Ok(PathBuf::from(r"D:\Tools\emu-launcher.old.exe")))
            .expect("sent");
        state.run = Some(Run {
            progress: Arc::new(Progress::default()),
            rx,
        });
        assert!(state.updating());
        assert!(state.tick(), "restart once");
        assert!(!state.tick(), "and only once");
        assert!(!state.updating());
        assert_eq!(state.available, None);
        let (tx, rx) = channel();
        tx.send(Err(UpdateError::NotWritable("access denied".into())))
            .expect("sent");
        state.run = Some(Run {
            progress: Arc::new(Progress::default()),
            rx,
        });
        assert!(!state.tick());
        let note = state.note.clone().expect("a note");
        assert!(
            note.text.starts_with("Update failed: cannot write next to"),
            "{}",
            note.text
        );
        assert!(!note.fades);
    }

    #[test]
    fn the_progress_text_counts_megabytes() {
        assert_eq!(progress_text(3_500_000, 12_000_001), "Updating… 3 / 13 MB");
        assert_eq!(progress_text(0, 0), "Updating… 0 / 0 MB");
    }

    /// Every text a headless pass of the top bar controls draws.
    fn drawn(updater: &mut SelfUpdater) -> Vec<String> {
        fn collect(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(text) => out.push(text.galley.text().to_string()),
                egui::epaint::Shape::Vec(shapes) => {
                    shapes.iter().for_each(|shape| collect(shape, out))
                }
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        let mut output = egui::FullOutput::default();
        for _ in 0..2 {
            output = ctx.run_ui(egui::RawInput::default(), |ui| {
                note_line(ui, updater);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        top_bar_controls(ui, updater);
                    });
                });
            });
            output.textures_delta.clear();
        }
        let mut lines = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut lines);
        }
        lines
    }

    #[test]
    fn the_top_bar_shows_the_version_the_update_button_and_the_notes() {
        let mut state = updater();
        let texts = drawn(&mut state);
        assert!(
            texts.iter().any(|t| *t == format!("v{CURRENT_VERSION}")),
            "{texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t.starts_with("Update to")),
            "{texts:?}"
        );
        state.available = Some(release("v0.2.0"));
        let texts = drawn(&mut state);
        assert!(texts.iter().any(|t| t == "Update to v0.2.0"), "{texts:?}");
        // The update running: its progress replaces the button.
        let progress = Arc::new(Progress::default());
        progress.set_stage(Stage::Downloading);
        progress.set_total(12_000_000);
        progress.add_done(3_000_000);
        let (_tx, rx) = channel();
        state.run = Some(Run { progress, rx });
        let texts = drawn(&mut state);
        assert!(
            texts.iter().any(|t| t == "Updating… 3 / 12 MB"),
            "{texts:?}"
        );
        assert!(!texts.iter().any(|t| t == "Update to v0.2.0"), "{texts:?}");
        // A note with its Dismiss button.
        state.run = None;
        state.say("Update failed: x", Tone::Bad, false);
        let texts = drawn(&mut state);
        assert!(texts.iter().any(|t| t == "Update failed: x"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Dismiss"), "{texts:?}");
    }
}
