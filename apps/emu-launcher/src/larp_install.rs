//! The "larp for this PC" part of the Setup sub-tab: which build of larp fits
//! the GPU, what is installed, what is newest, and the one button that
//! installs, updates or switches it (the engine is [`crate::larp_release`]).
//! All network and disk work runs on background threads; [`InstallState::tick`]
//! collects it each frame. `emu-launcher --setup-larp` does the same without a
//! window ([`run_headless`]).

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex};

use eframe::egui;

use crate::larp_location::{self as location, Candidate, Kind};
use crate::larp_release::{
    self as release, Action, Flavor, Included, Installed, KeptVersion, Outcome, Progress,
    ReleaseError, ReleaseInfo, SetupRequest, Stage,
};
use crate::settings::{self, GpuVendor, LarpBuild, Settings};
use crate::style::{self, Tone};

// ---------------------------------------------------------------------------
// Pure helpers.

/// "Install larp v1.1.2-amd (121 MB)", "Update to v1.1.2", "Switch to the AMD
/// build", "Up to date". `None` while nothing is known of the latest release.
/// The `bool` says whether the button does something.
pub fn primary_label(
    action: Option<Action>,
    latest: Option<&ReleaseInfo>,
    flavor: Flavor,
) -> (String, bool) {
    match (action, latest) {
        (Some(Action::Install), Some(latest)) => (
            format!("Install larp {} ({} MB)", latest.tag, latest.size_mb()),
            true,
        ),
        (Some(Action::Update), Some(latest)) => (format!("Update to {}", latest.tag), true),
        (Some(Action::Switch), _) => (format!("Switch to the {} build", flavor.label()), true),
        (Some(Action::UpToDate), _) => ("Up to date".to_string(), false),
        _ => ("Find the latest larp".to_string(), true),
    }
}

/// What the installed package brings, as short names (the chips of the
/// Setup tab).
pub fn included_items(included: &Included) -> Vec<&'static str> {
    let mut parts = Vec::new();
    match (included.fsr_upscaling, included.fsr_frame_generation) {
        (true, true) => parts.push("FSR upscaling + frame generation"),
        (true, false) => parts.push("FSR upscaling"),
        (false, true) => parts.push("FSR frame generation"),
        (false, false) => {}
    }
    match (included.dlss_upscaling, included.dlss_frame_generation) {
        (true, true) => parts.push("DLSS upscaling + frame generation"),
        (true, false) => parts.push("DLSS upscaling"),
        (false, true) => parts.push("DLSS frame generation"),
        (false, false) => {}
    }
    if included.d3d12_runtime {
        parts.push("D3D12 runtime");
    }
    if included.shaders {
        parts.push("replacement shaders");
    }
    parts
}

/// What the installed package brings, as one line.
pub fn included_text(included: &Included) -> String {
    let parts = included_items(included);
    if parts.is_empty() {
        "Included: nothing found beside larp.exe".to_string()
    } else {
        format!("Included: {}", parts.join(", "))
    }
}

/// The progress line of a run: `Downloading 12 / 121 MB`, `Verifying…`,
/// `Unpacking 40 / 200`, `Done`.
pub fn stage_text(stage: Stage, done: u64, total: u64) -> String {
    let mb = |bytes: u64| bytes / 1_000_000;
    match stage {
        Stage::Idle | Stage::Checking => "Checking…".to_string(),
        Stage::Downloading => format!("Downloading {} / {} MB", mb(done), mb(total)),
        Stage::Verifying => "Verifying…".to_string(),
        Stage::Unpacking => format!("Unpacking {done} / {total}"),
        Stage::Done => "Done".to_string(),
    }
}

/// The fraction of a bar for a stage (0 to 1), when it has one.
pub fn stage_fraction(stage: Stage, done: u64, total: u64) -> Option<f32> {
    match stage {
        Stage::Downloading | Stage::Unpacking if total > 0 => {
            Some((done as f32 / total as f32).clamp(0.0, 1.0))
        }
        Stage::Done => Some(1.0),
        _ => None,
    }
}

/// The installed package's larp.exe in a home, when there is a package there
/// (the launcher's marker or BUILD.txt, and `bin\larp.exe`).
pub fn installed_exe(home: &Path) -> Option<PathBuf> {
    let exe = home.join("bin").join("larp.exe");
    (exe.is_file() && release::read_installed(home).is_some()).then_some(exe)
}

/// Whether settings name a larp.exe other than the installed one: then the
/// launch ignores the install, and the tab offers "Use the installed larp".
pub fn other_larp_exe(settings: &Settings, installed: Option<&Path>) -> Option<PathBuf> {
    let chosen = settings.larp_exe.as_ref()?;
    let installed = installed?;
    let norm = |path: &Path| path.to_string_lossy().replace('/', "\\").to_lowercase();
    (norm(chosen) != norm(installed)).then(|| chosen.clone())
}

/// What a failed check or download says when git.larpcity.xyz, git.gtahub.st,
/// and GitHub could not be reached or answered with something unusable: calm,
/// and the same for every cause.
pub const UNREACHABLE: &str =
    "Couldn't reach git.larpcity.xyz, git.gtahub.st, or GitHub; try again later.";

/// What the launcher's own update check says for the same causes: it reads
/// GitHub only, so it never names git.larpcity.xyz.
pub const UNREACHABLE_GITHUB: &str = "Couldn't reach GitHub; try again later.";

/// The line for a failed check or download: [`UNREACHABLE`] when it is about
/// reaching GitHub or git.larpcity.xyz (no network, a missing repository, rate
/// limits, an answer that is not the releases list), else what went wrong.
pub fn calm_error(error: &ReleaseError) -> String {
    match error {
        ReleaseError::Network(_)
        | ReleaseError::RateLimited(_)
        | ReleaseError::Http(_)
        | ReleaseError::Parse(_)
        | ReleaseError::Remote { .. } => UNREACHABLE.to_string(),
        other => other.to_string(),
    }
}

/// The folder to store for a picked install folder: `None` (the default)
/// when it is the default home.
pub fn home_choice(picked: PathBuf, default_home: &Path) -> Option<PathBuf> {
    let norm = |path: &Path| {
        path.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    };
    (norm(&picked) != norm(default_home)).then_some(picked)
}

// ---------------------------------------------------------------------------
// State.

/// One install, update or switch running on a thread.
struct Run {
    progress: Arc<Progress>,
    rx: Receiver<Result<Outcome, ReleaseError>>,
    log: Arc<Mutex<Vec<String>>>,
    /// A switch to this kept version (no download), not an install.
    switching: Option<String>,
}

/// What the "larp for this PC" part of the tab keeps.
#[derive(Default)]
pub struct InstallState {
    /// The GPU's make and name, set by the page each frame.
    pub vendor: Option<GpuVendor>,
    pub gpu_name: Option<String>,
    /// The GPU scan is done (the automatic build choice is known).
    pub scanned: bool,
    /// The active GPU's dedicated video memory, in bytes.
    pub vram_bytes: Option<u64>,
    /// An install, update or switch finished well (taken by whoever reacts).
    pub finished_ok: bool,
    /// The newest release for the build it was checked for.
    pub latest: Option<ReleaseInfo>,
    pub check_error: Option<String>,
    /// What the install folder holds.
    pub installed: Option<Installed>,
    pub installed_exe: Option<PathBuf>,
    pub included: Option<Included>,
    home_seen: Option<PathBuf>,
    /// The versions kept in the install folder (the newest saved first).
    pub kept: Vec<KeptVersion>,
    /// The tag of the kept version the user is asked to confirm a switch to.
    pub confirm_switch: Option<String>,
    /// larp.exe of the install runs (looked at once a second).
    pub larp_running: bool,
    running_checked: Option<std::time::Instant>,
    /// larp is a source build: the one-click download is not what updates it.
    pub source_active: bool,
    /// The check in flight was asked for by the user (an automatic one fails
    /// silently).
    check_manual: bool,
    /// larp installs found in the usual places (when none is set), once.
    pub detected: Option<Vec<Candidate>>,
    detect_rx: Option<Receiver<Vec<Candidate>>>,
    /// A folder was picked for the install: the run starts when the newest
    /// release is known.
    pending_run: bool,
    /// What the last pick said (the folder rule applied, or why not).
    pub message: Option<(Tone, String)>,
    /// The last run's result line (good) or error.
    pub result: Option<Result<String, String>>,
    /// The log of the last run.
    pub log: Vec<String>,
    checking: Option<Receiver<Result<ReleaseInfo, ReleaseError>>>,
    run: Option<Run>,
    pick: Option<(Pick, Receiver<Option<PathBuf>>)>,
    last_read: Option<std::time::Instant>,
}

/// What a folder picker is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    /// "Install larp…": where the download goes.
    InstallHere,
    /// "I already have larp…" / "Use a different larp…" / "Find it…".
    HaveLarp,
}

impl InstallState {
    /// The build to install for these settings and this GPU.
    pub fn flavor(&self, settings: &Settings) -> Flavor {
        settings.larp_build.resolve(self.vendor)
    }

    pub fn checking(&self) -> bool {
        self.checking.is_some()
    }

    /// A setup is running.
    pub fn running(&self) -> bool {
        self.run.is_some()
    }

    /// The tag of the kept version a running switch puts back.
    pub fn switching(&self) -> Option<&str> {
        self.run.as_ref()?.switching.as_deref()
    }

    /// The running setup's stage and counts, for a progress bar (none for a
    /// switch, which has no steps to count).
    pub fn progress(&self) -> Option<(Stage, u64, u64)> {
        let run = self.run.as_ref().filter(|run| run.switching.is_none())?;
        let (done, total) = run.progress.counts();
        Some((run.progress.stage(), done, total))
    }

    /// What to do about the installed larp, once the newest release for the
    /// chosen build is known.
    pub fn action(&self, settings: &Settings) -> Option<Action> {
        if self.source_active {
            return None;
        }
        let latest = self.latest.as_ref()?;
        let flavor = self.flavor(settings);
        // A check made for the other build says nothing about this one.
        (latest.flavor == flavor).then(|| release::decide(self.installed.as_ref(), latest, flavor))
    }

    /// An update or switch of the installed larp is waiting: its tag, for the
    /// tab's badge. (Nothing installed yet is no "update".)
    pub fn available(&self, settings: &Settings) -> Option<String> {
        match self.action(settings)? {
            Action::Update | Action::Switch => {
                self.latest.as_ref().map(|latest| latest.tag.clone())
            }
            Action::Install | Action::UpToDate => None,
        }
    }

    /// Reads what the install folder holds (cheap: a few small files).
    fn read_home(&mut self, home: &Path) {
        self.installed = release::read_installed(home);
        self.installed_exe = installed_exe(home);
        self.included = self
            .installed_exe
            .as_ref()
            .and_then(|exe| exe.parent())
            .map(release::included_in);
        self.kept = release::kept_versions(home);
    }

    /// Asks git.larpcity.xyz and GitHub for the newest release of the chosen
    /// build (on a thread).
    /// `manual`: the user asked (Check now, Install…): a failure is told, as
    /// one calm line. The automatic check at start fails silently and tries
    /// again at the next start.
    pub fn start_check(&mut self, settings: &Settings, manual: bool) {
        if self.checking.is_some() || self.run.is_some() {
            return;
        }
        let flavor = self.flavor(settings);
        let prereleases = settings.larp_prereleases;
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(release::check_latest(flavor, prereleases));
        });
        self.check_manual = manual;
        self.checking = Some(rx);
    }

    /// Starts the install, update or switch the tab offers, when it offers
    /// one. Returns false when there is nothing to do. The target is the
    /// active install ([`Settings::larp_install_root`]): an existing package is
    /// updated where it is.
    pub fn start_run(&mut self, settings: &Settings) -> bool {
        if self.run.is_some() || self.checking.is_some() {
            return false;
        }
        if !matches!(
            self.action(settings),
            Some(Action::Install | Action::Update | Action::Switch)
        ) {
            return false;
        }
        let request = self.setup_request(settings);
        let progress = Arc::new(Progress::default());
        let log = Arc::new(Mutex::new(Vec::new()));
        let (tx, rx) = channel();
        {
            let (progress, log) = (progress.clone(), log.clone());
            std::thread::spawn(move || {
                let result = release::run_setup(
                    &request,
                    None,
                    &crate::settings::larp_ini::running_larp_images,
                    &progress,
                    &mut |line| {
                        if let Ok(mut log) = log.lock() {
                            log.push(line.to_string());
                        }
                    },
                );
                let _ = tx.send(result);
            });
        }
        self.result = None;
        self.log.clear();
        self.run = Some(Run {
            progress,
            rx,
            log,
            switching: None,
        });
        true
    }

    /// Whether a switch to a kept version can start now, and if not, why
    /// (for the buttons' hover text).
    pub fn switch_blocked(&self) -> Option<&'static str> {
        if self.larp_running {
            Some("Close larp first")
        } else if self.run.is_some() || self.pending_run {
            Some("Wait until the update or setup has finished")
        } else {
            None
        }
    }

    /// Puts the kept version `tag` back, on a thread (no download). Returns
    /// false when it cannot start now.
    pub fn start_switch(&mut self, settings: &Settings, tag: &str) -> bool {
        if self.switch_blocked().is_some() || self.source_active {
            return false;
        }
        let home = settings.larp_install_root();
        let progress = Arc::new(Progress::default());
        let log = Arc::new(Mutex::new(Vec::new()));
        let (tx, rx) = channel();
        {
            let (log, tag) = (log.clone(), tag.to_string());
            std::thread::spawn(move || {
                let mut say = |line: &str| {
                    if let Ok(mut log) = log.lock() {
                        log.push(line.to_string());
                    }
                };
                let result = release::switch_to_version(
                    &home,
                    &tag,
                    &crate::settings::larp_ini::running_larp_images(),
                )
                .map(|report| {
                    if let Some(note) = &report.keep_note {
                        say(note);
                    }
                    // The Flags page lists the switches of the version now
                    // installed; failing to save that list changes nothing.
                    crate::larp_flags::refresh_saved_doc(&home, &report.tag, &mut say);
                    Outcome::Restored {
                        from: report.from.unwrap_or_default(),
                        tag: report.tag,
                    }
                });
                let _ = tx.send(result);
            });
        }
        self.result = None;
        self.log.clear();
        self.message = None;
        self.run = Some(Run {
            progress,
            rx,
            log,
            switching: Some(tag.to_string()),
        });
        true
    }

    /// What an install, update or switch is asked to do: the active install
    /// ([`Settings::larp_install_root`]) gets the chosen build.
    pub fn setup_request(&self, settings: &Settings) -> SetupRequest {
        SetupRequest {
            home: settings.larp_install_root(),
            flavor: self.flavor(settings),
            prereleases: settings.larp_prereleases,
            downloads: settings::base_dir().join("downloads"),
        }
    }

    /// Cancels a running setup (it stops while downloading or unpacking).
    pub fn cancel(&mut self) {
        if let Some(run) = &self.run {
            run.progress.cancel();
        }
    }

    /// Opens a folder picker (on its own thread) for `what`, starting in
    /// `start`.
    fn start_pick(&mut self, what: Pick, start: Option<PathBuf>) {
        if self.pick.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let _ = std::thread::Builder::new()
            .name("emu-pick-larp".into())
            .spawn(move || {
                let mut dialog = rfd::FileDialog::new().set_title(match what {
                    Pick::InstallHere => "Pick the folder larp goes in (an empty folder is best)",
                    Pick::HaveLarp => "Pick the folder you already have larp in",
                });
                if let Some(start) = start.filter(|dir| dir.is_dir()) {
                    dialog = dialog.set_directory(start);
                }
                let _ = tx.send(dialog.pick_folder());
            });
        self.pick = Some((what, rx));
    }

    /// Takes in the folder a picker returned.
    fn picked(&mut self, what: Pick, picked: &Path, settings: &mut Settings) -> bool {
        match what {
            Pick::InstallHere => match location::install_target(picked) {
                Ok(target) => {
                    location::apply_install_target(settings, &target);
                    self.message = target.note.clone().map(|note| (Tone::Muted, note));
                    self.result = None;
                    self.pending_run = true;
                    true
                }
                Err(why) => {
                    self.message = Some((Tone::Bad, why));
                    false
                }
            },
            Pick::HaveLarp => match location::validate_existing(picked) {
                Ok(found) => {
                    location::apply_found(settings, &found);
                    self.message = None;
                    self.result = None;
                    self.home_seen = None;
                    true
                }
                Err(why) => {
                    self.message = Some((Tone::Bad, why));
                    false
                }
            },
        }
    }

    /// Uses one of the installs the scan found.
    pub fn use_candidate(&mut self, settings: &mut Settings, candidate: &Candidate) {
        location::apply_found(
            settings,
            &location::Found::Package {
                root: candidate.root.clone(),
            },
        );
        self.message = None;
        self.home_seen = None;
    }

    /// Collects finished work. Returns whether settings.toml changed (the
    /// last-check time, a picked folder).
    pub fn tick(&mut self, settings: &mut Settings, now_unix: u64) -> bool {
        let mut save = false;
        let kind = location::classify(settings);
        self.source_active = matches!(kind, Kind::Source { .. });
        // The install folder, read at most once a second and after a run.
        let home = settings.larp_install_root();
        let stale = self
            .last_read
            .is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(1));
        // Whether larp runs: once a second (never in the unit tests, which set
        // `larp_running` themselves).
        if !cfg!(test)
            && self
                .running_checked
                .is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(1))
        {
            self.running_checked = Some(std::time::Instant::now());
            self.larp_running = settings::larp_ini::larp_busy(
                false,
                self.installed_exe.as_deref(),
                &settings::larp_ini::running_larp_images(),
            );
        }
        if self.home_seen.as_deref() != Some(home.as_path()) || (stale && self.run.is_none()) {
            self.read_home(&home);
            self.home_seen = Some(home);
            self.last_read = Some(std::time::Instant::now());
        }
        if let Some(rx) = &self.checking {
            match rx.try_recv() {
                Ok(Ok(latest)) => {
                    self.check_error = None;
                    self.latest = Some(latest);
                    settings.larp_last_check = Some(now_unix);
                    save = true;
                    self.checking = None;
                }
                Ok(Err(error)) => {
                    // An automatic check says nothing (the last known state
                    // stays, the time of the last check is not touched, the
                    // next start tries again); the user's own says so calmly.
                    if self.check_manual {
                        self.check_error = Some(calm_error(&error));
                    }
                    self.checking = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.checking = None,
            }
        }
        if let Some(run) = &self.run {
            if let Ok(log) = run.log.lock() {
                self.log = log.clone();
            }
            match run.rx.try_recv() {
                Ok(result) => {
                    self.finished_ok = result.is_ok();
                    // The update pop-up must not offer again the version the
                    // user just switched away from (a newer one still is).
                    if let Ok(Outcome::Restored { from, .. }) = &result
                        && !from.is_empty()
                    {
                        settings.larp_skipped_tag = Some(from.clone());
                        save = true;
                    }
                    self.result = Some(match result {
                        Ok(outcome) => Ok(outcome.summary()),
                        Err(error) => Err(calm_error(&error)),
                    });
                    self.run = None;
                    // What is installed has changed: read it again now.
                    self.home_seen = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.run = None,
            }
        }
        if let Some((what, rx)) = &self.pick {
            let what = *what;
            match rx.try_recv() {
                Ok(Some(picked)) => {
                    self.pick = None;
                    save |= self.picked(what, &picked, settings);
                }
                Ok(None) | Err(TryRecvError::Disconnected) => self.pick = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        // A folder was picked for the install: go on once the newest release
        // is known (asking for it when it is not).
        if self.pending_run && self.run.is_none() && self.checking.is_none() {
            match self.action(settings) {
                Some(Action::Install | Action::Update | Action::Switch) => {
                    self.pending_run = false;
                    self.start_run(settings);
                }
                Some(Action::UpToDate) => self.pending_run = false,
                None if self.check_error.is_some() => self.pending_run = false,
                None => self.start_check(settings, true),
            }
        }
        // Nothing set: look for a larp the user forgot about, once, in the
        // usual places (no recursion; failures are silent).
        let lost = matches!(kind, Kind::None | Kind::Missing { .. });
        if lost && self.detected.is_none() && self.detect_rx.is_none() && !cfg!(test) {
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                let _ = tx.send(location::detect(&location::default_bases()));
            });
            self.detect_rx = Some(rx);
        }
        if let Some(rx) = &self.detect_rx {
            match rx.try_recv() {
                Ok(found) => {
                    self.detected = Some(found);
                    self.detect_rx = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.detected = Some(Vec::new());
                    self.detect_rx = None;
                }
            }
        }
        save
    }

    /// Wants repaints while something runs.
    pub fn busy(&self) -> bool {
        self.checking.is_some()
            || self.run.is_some()
            || self.pick.is_some()
            || self.pending_run
            || self.detect_rx.is_some()
    }
}

// ---------------------------------------------------------------------------
// Drawing.

fn small(ui: &mut egui::Ui, text: impl Into<String>, tone: Tone) {
    style::note(ui, text, tone);
}

/// Opens a folder in Explorer.
fn open_folder(path: &Path) {
    let _ = std::fs::create_dir_all(path);
    let _ = std::process::Command::new("explorer").arg(path).spawn();
}

/// Opens a web address in the default browser.
fn open_url(url: &str) {
    if url.starts_with("https://") {
        let _ = std::process::Command::new("explorer").arg(url).spawn();
    }
}

/// The text of the install button: the tag and size once the newest release is
/// known.
pub fn install_button_label(latest: Option<&ReleaseInfo>, flavor: Flavor) -> String {
    match latest {
        Some(latest) if latest.flavor == flavor => {
            format!("Install larp {} ({} MB)…", latest.tag, latest.size_mb())
        }
        _ => "Install larp…".to_string(),
    }
}

/// Where a picker opens: the parent of the default folder for an install, the
/// parent of what is there for finding larp.
fn pick_start(settings: &Settings, what: Pick) -> Option<PathBuf> {
    match what {
        Pick::InstallHere => settings::larp_home().parent().map(Path::to_path_buf),
        Pick::HaveLarp => settings
            .larp_install_root()
            .parent()
            .map(Path::to_path_buf)
            .or_else(|| Some(settings::documents_dir())),
    }
}

/// The scan's finds, each with its button. Returns whether one was used.
fn found_list(ui: &mut egui::Ui, state: &mut InstallState, settings: &mut Settings) -> bool {
    let mut used = false;
    let found = state.detected.clone().unwrap_or_default();
    for candidate in &found {
        ui.horizontal(|ui| {
            small(ui, candidate.text(), Tone::Normal);
            if style::small_button(ui, "Use this one").clicked() {
                state.use_candidate(settings, candidate);
                used = true;
            }
        });
    }
    used
}

/// The "Installed …" line: the tag and the build, or that nothing is.
pub fn installed_line(installed: Option<&Installed>) -> String {
    match installed {
        Some(installed) => format!("Installed {} ({})", installed.tag, installed.build.label()),
        None => "Not installed".to_string(),
    }
}

/// The "Latest …" line: the newest release's tag and date.
pub fn latest_line(latest: &ReleaseInfo) -> String {
    format!("Latest {} · {}", latest.tag, latest.date())
}

/// A compact path in the monospace face, cut in the middle, the whole path on
/// hover.
fn path_value(ui: &mut egui::Ui, path: &Path, max: usize) {
    let full = path.display().to_string();
    style::path_text(
        ui,
        &settings::truncate_middle(&full, max),
        &full,
        style::TEXT,
    );
}

/// The pre-releases checkbox, shown for every build.
pub const PRERELEASES_LABEL: &str = "Offer pre-releases (test builds)";
/// What the row says under it.
pub const PRERELEASES_HINT: &str = "Release candidates (test builds) of the chosen build. A build with no stable release yet (Intel Arc for now) uses its test builds either way. You can switch back to a kept version at any time.";

/// The line under the hint when the offered release is a test build although
/// the choice is off: the build has no stable release.
pub fn no_stable_line(flavor: Flavor) -> String {
    format!(
        "No stable {} release yet; offering the newest test build.",
        build_label(flavor)
    )
}

/// Draws "larp for this PC". Returns whether settings.toml has to be saved.
pub fn install_section(
    ui: &mut egui::Ui,
    state: &mut InstallState,
    settings: &mut Settings,
) -> bool {
    let mut save = false;
    let flavor = state.flavor(settings);
    let kind = location::classify(settings);
    let root = settings.larp_install_root();
    style::card(ui, "larp for this PC", |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        let busy = state.running() || state.pending_run;
        // The GPU and the build.
        let gpu = match (&state.gpu_name, state.scanned) {
            (Some(name), _) => name.clone(),
            (None, false) => "Detecting GPU…".to_string(),
            (None, true) => "No GPU found".to_string(),
        };
        style::row(ui, "GPU", |ui| {
            let width = ui.available_width();
            ui.allocate_ui_with_layout(
                egui::vec2(width, style::ROW_HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.add(
                        egui::Label::new(egui::RichText::new(gpu.clone()).size(style::size::BODY))
                            .truncate(),
                    );
                },
            );
        });
        style::divider(ui);
        style::row(ui, "larp build", |ui| {
            let current = match settings.larp_build {
                LarpBuild::Auto => format!("Automatic ({})", flavor.label()),
                other => other.label().to_string(),
            };
            ui.add_enabled_ui(!busy, |ui| {
                egui::ComboBox::from_id_salt("larp-build")
                    .selected_text(current)
                    .width(210.0)
                    .show_ui(ui, |ui| {
                        for choice in LarpBuild::ALL {
                            let label = match choice {
                                LarpBuild::Auto => {
                                    format!("Automatic ({})", choice.resolve(state.vendor).label())
                                }
                                other => other.label().to_string(),
                            };
                            if ui
                                .selectable_label(settings.larp_build == choice, label)
                                .clicked()
                                && settings.larp_build != choice
                            {
                                settings.larp_build = choice;
                                save = true;
                            }
                        }
                    });
            });
        });
        // Release candidates are an opt-in of every build. Changing it makes
        // the last check stale: look again at once, so the offer follows the
        // choice.
        style::divider(ui);
        style::row(ui, "", |ui| {
            ui.vertical(|ui| {
                let mut on = settings.larp_prereleases;
                let changed = ui
                    .add_enabled(
                        !busy && !state.checking(),
                        egui::Checkbox::new(&mut on, PRERELEASES_LABEL),
                    )
                    .changed();
                if changed {
                    settings.larp_prereleases = on;
                    save = true;
                    state.latest = None;
                    state.check_error = None;
                    state.start_check(settings, true);
                }
                small(ui, PRERELEASES_HINT, Tone::Muted);
                if !settings.larp_prereleases
                    && state
                        .latest
                        .as_ref()
                        .is_some_and(|latest| latest.prerelease && latest.flavor == flavor)
                {
                    small(ui, no_stable_line(flavor), Tone::Muted);
                }
            });
        });
        style::divider(ui);
        match &kind {
            Kind::Source { clone, .. } => {
                // A source build: updated by "Update & build" below, never by
                // the download.
                ui.label(format!(
                    "Your larp is a source build at {}",
                    clone.display()
                ));
                small(
                    ui,
                    "Update it with Update & build under Build from source.",
                    Tone::Muted,
                );
                ui.add_space(4.0);
                if ui
                    .add_enabled_ui(!busy, |ui| {
                        style::secondary_button(ui, "Switch to the official download…")
                    })
                    .inner
                    .clicked()
                {
                    let start = pick_start(settings, Pick::InstallHere);
                    state.start_pick(Pick::InstallHere, start);
                }
            }
            Kind::Missing { old } => {
                style::banner(ui, Tone::Warn, &location::moved_message(old), None);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled_ui(!busy, |ui| style::secondary_button(ui, "Find it…"))
                        .inner
                        .clicked()
                    {
                        let start = pick_start(settings, Pick::HaveLarp);
                        state.start_pick(Pick::HaveLarp, start);
                    }
                    if ui
                        .add_enabled_ui(!busy, |ui| style::secondary_button(ui, "Install again…"))
                        .inner
                        .clicked()
                    {
                        let start = pick_start(settings, Pick::InstallHere);
                        state.start_pick(Pick::InstallHere, start);
                    }
                });
                save |= found_list(ui, state, settings);
            }
            Kind::None => {
                style::status_row(ui, Tone::Muted, "larp is not installed", None);
                match (&state.latest, &state.check_error) {
                    (Some(latest), _) if latest.flavor == flavor => {
                        ui.horizontal(|ui| {
                            small(ui, latest_line(latest), Tone::Normal);
                            if ui.link("release notes").clicked() {
                                open_url(&latest.html_url);
                            }
                        });
                    }
                    (_, Some(error)) => small(ui, error.clone(), Tone::Muted),
                    _ => {}
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let label = install_button_label(state.latest.as_ref(), flavor);
                    if ui
                        .add_enabled_ui(!busy, |ui| style::primary_button(ui, &label))
                        .inner
                        .clicked()
                    {
                        let start = pick_start(settings, Pick::InstallHere);
                        state.start_pick(Pick::InstallHere, start);
                    }
                    if ui
                        .add_enabled_ui(!busy, |ui| {
                            style::secondary_button(ui, "I already have larp…")
                        })
                        .inner
                        .clicked()
                    {
                        let start = pick_start(settings, Pick::HaveLarp);
                        state.start_pick(Pick::HaveLarp, start);
                    }
                });
                save |= found_list(ui, state, settings);
            }
            Kind::Package { .. } | Kind::Custom { .. } => {
                // The install folder: where the package is, wherever that is.
                style::row(ui, "Install folder", |ui| {
                    let width = ui.available_width();
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, style::ROW_HEIGHT),
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            if ui
                                .add_enabled_ui(!busy, |ui| {
                                    style::small_button(ui, "Use a different larp…")
                                })
                                .inner
                                .clicked()
                            {
                                let start = pick_start(settings, Pick::HaveLarp);
                                state.start_pick(Pick::HaveLarp, start);
                            }
                            if style::small_button(ui, "Open").clicked() {
                                open_folder(&root);
                            }
                            ui.with_layout(
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    let max = ((ui.available_width() / 7.4) as usize).clamp(14, 70);
                                    path_value(ui, &root, max);
                                },
                            );
                        },
                    );
                });
            }
        }
        if matches!(kind, Kind::Package { .. } | Kind::Custom { .. }) {
            style::divider(ui);
            // Installed and latest.
            style::row(ui, "Version", |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add_space(5.0);
                    let installed = installed_line(state.installed.as_ref());
                    match &state.installed {
                        Some(_) => ui.label(egui::RichText::new(installed)),
                        None => ui.label(style::small_text(installed, Tone::Muted)),
                    };
                    match (&state.latest, &state.check_error) {
                        (Some(latest), _) if latest.flavor == flavor => {
                            ui.horizontal(|ui| {
                                small(ui, latest_line(latest), Tone::Muted);
                                if ui.link("release notes").clicked() {
                                    open_url(&latest.html_url);
                                }
                            });
                        }
                        (_, Some(error)) => small(ui, error.clone(), Tone::Muted),
                        _ => small(ui, "Latest not checked yet", Tone::Muted),
                    }
                });
            });
            if let Some(included) = &state.included {
                style::divider(ui);
                style::row(ui, "Included", |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        let items = included_items(included);
                        if items.is_empty() {
                            small(ui, "nothing found beside larp.exe", Tone::Muted);
                        }
                        for item in items {
                            style::chip(ui, item, Tone::Muted);
                        }
                    });
                });
            }
            if let Some(other) = other_larp_exe(settings, state.installed_exe.as_deref()) {
                ui.add_space(2.0);
                let text = format!(
                    "The launcher is set to use another larp.exe ({}), not the installed one.",
                    other.display()
                );
                if style::banner(ui, Tone::Warn, &text, Some("Use the installed larp")) {
                    settings.larp_exe = None;
                    save = true;
                }
            }
        }
        // The one button, or the progress.
        let has_primary = matches!(kind, Kind::Package { .. } | Kind::Custom { .. });
        ui.add_space(6.0);
        if let Some(tag) = state.switching() {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(14.0));
                small(ui, format!("Switching to {tag}…"), Tone::Muted);
            });
        } else if let Some(run) = &state.run {
            let (done, total) = run.progress.counts();
            let stage = run.progress.stage();
            let mut bar = egui::ProgressBar::new(stage_fraction(stage, done, total).unwrap_or(0.0))
                .text(stage_text(stage, done, total))
                .fill(style::ACCENT)
                .corner_radius(egui::CornerRadius::same(style::WIDGET_RADIUS))
                .desired_height(22.0);
            if stage_fraction(stage, done, total).is_none() {
                bar = bar.animate(true);
            }
            ui.add(bar);
            let can_cancel = matches!(
                stage,
                Stage::Checking | Stage::Downloading | Stage::Unpacking
            );
            if ui
                .add_enabled_ui(can_cancel, |ui| style::secondary_button(ui, "Cancel"))
                .inner
                .clicked()
            {
                state.cancel();
            }
        } else if has_primary {
            let action = state.action(settings);
            let (label, enabled) = primary_label(action, state.latest.as_ref(), flavor);
            let enabled = enabled && !state.checking();
            ui.horizontal(|ui| {
                let clicked = ui
                    .add_enabled_ui(enabled, |ui| {
                        style::button(
                            ui,
                            style::ButtonKind::Primary,
                            &label,
                            egui::vec2(180.0, 38.0),
                            false,
                            (action.is_some()).then_some(style::glyph::DOWNLOAD),
                        )
                    })
                    .inner
                    .clicked();
                if clicked {
                    if action.is_none() {
                        state.start_check(settings, true);
                    } else {
                        state.start_run(settings);
                    }
                }
                if ui
                    .add_enabled_ui(!state.checking(), |ui| {
                        style::button(
                            ui,
                            style::ButtonKind::Secondary,
                            "Check now",
                            egui::vec2(0.0, 38.0),
                            false,
                            Some(style::glyph::REFRESH),
                        )
                    })
                    .inner
                    .clicked()
                {
                    state.start_check(settings, true);
                }
                if state.checking() {
                    ui.add(egui::Spinner::new().size(14.0));
                    small(ui, "Checking…", Tone::Muted);
                }
            });
        } else if state.checking() || state.pending_run {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(14.0));
                small(ui, "Getting ready…", Tone::Muted);
            });
        }
        if let Some((tone, text)) = &state.message {
            small(ui, text.clone(), *tone);
        }
        match &state.result {
            Some(Ok(line)) => {
                style::banner(ui, Tone::Good, line, None);
            }
            Some(Err(error)) if error == UNREACHABLE => {
                style::banner(ui, Tone::Muted, error, None);
            }
            Some(Err(error)) => {
                style::banner(ui, Tone::Bad, &format!("Failed: {error}"), None);
            }
            None => {}
        }
    });
    save
}

// ---------------------------------------------------------------------------
// Other versions on this PC.

/// The empty state of the list of kept versions.
pub const NO_KEPT_VERSIONS: &str = "When larp updates, the versions it replaces are kept here (the last 3), so you can switch back.";

/// What the confirmation of a switch says under its title.
pub const SWITCH_WARNING: &str = "Your saves, settings and shader cache stay. larp keeps every version's shaders in its cache, so this usually needs no rebuild.";

/// "AMD", "Intel Arc" or "Standard", for a kept version's row.
pub fn build_label(build: Flavor) -> &'static str {
    match build {
        Flavor::Amd => "AMD",
        Flavor::Arc => "Intel Arc",
        Flavor::Standard => "Standard",
    }
}

/// A size in megabytes, for a kept version's row: `121 MB`.
pub fn size_text(bytes: u64) -> String {
    format!("{} MB", bytes.div_ceil(1_000_000))
}

/// The calendar date (`2026-12-05`) of unix seconds, for a clock that is
/// `offset` seconds ahead of UTC.
pub fn date_text(unix: u64, offset: i64) -> String {
    let (year, month, day, ..) = release::utc_parts(i64::try_from(unix).unwrap_or(0) + offset);
    format!("{year:04}-{month:02}-{day:02}")
}

/// How far this PC's clock is ahead of UTC now, rounded to a quarter of an
/// hour.
fn local_offset() -> i64 {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: `GetLocalTime` only fills in and returns a `SYSTEMTIME`.
    let now = unsafe { GetLocalTime() };
    let local = release::unix_from_utc(
        i64::from(now.wYear),
        u32::from(now.wMonth),
        u32::from(now.wDay),
        u32::from(now.wHour),
        u32::from(now.wMinute),
        u32::from(now.wSecond),
    );
    let diff = local - i64::try_from(crate::larp_update::unix_now()).unwrap_or(0);
    (diff + 450).div_euclid(900) * 900
}

/// Draws "Other versions on this PC": the versions the launcher kept when
/// larp was updated, each with a button that puts it back (after a
/// confirmation). Only for a package install.
pub fn versions_section(ui: &mut egui::Ui, state: &mut InstallState, settings: &Settings) {
    if !matches!(
        location::classify(settings),
        Kind::Package { .. } | Kind::Custom { .. }
    ) {
        return;
    }
    let blocked = state.switch_blocked();
    let offset = local_offset();
    // Never the version that is installed (a stale entry is no choice).
    let installed_tag = state.installed.as_ref().map(|i| i.tag.as_str());
    let kept: Vec<KeptVersion> = state
        .kept
        .iter()
        .filter(|version| Some(version.tag.as_str()) != installed_tag)
        .cloned()
        .collect();
    let mut asked: Option<String> = None;
    style::card(ui, "Other versions on this PC", |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        if kept.is_empty() {
            small(ui, NO_KEPT_VERSIONS, Tone::Muted);
            return;
        }
        for (index, version) in kept.iter().enumerate() {
            if index > 0 {
                style::divider(ui);
            }
            style::hover_row(ui, |ui| {
                let width = ui.available_width();
                ui.allocate_ui_with_layout(
                    egui::vec2(width, style::ROW_HEIGHT),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        let clicked = ui
                            .add_enabled_ui(blocked.is_none(), |ui| {
                                let button = style::secondary_button(ui, "Switch to");
                                match blocked {
                                    Some(reason) => button.on_disabled_hover_text(reason),
                                    None => button,
                                }
                            })
                            .inner
                            .clicked();
                        if clicked {
                            asked = Some(version.tag.clone());
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            ui.label(style::semibold(ui, version.tag.clone(), style::size::BODY));
                            style::chip(ui, build_label(version.build), Tone::Muted);
                            small(
                                ui,
                                format!(
                                    "saved {} · {}",
                                    date_text(version.saved_at, offset),
                                    size_text(version.bytes)
                                ),
                                Tone::Muted,
                            );
                        });
                    },
                );
            });
        }
    });
    if asked.is_some() {
        state.confirm_switch = asked;
    }
    // The confirmation.
    if let Some(tag) = state.confirm_switch.clone() {
        let mut answer: Option<bool> = None;
        style::modal(ui.ctx(), egui::Id::unique("keep-versions-confirm"), |ui| {
            style::modal_title(ui, &format!("Switch larp to {tag}?"));
            ui.add(egui::Label::new(SWITCH_WARNING).wrap());
            ui.add_space(6.0);
            style::modal_buttons(ui, |ui| {
                if ui
                    .add_enabled_ui(blocked.is_none(), |ui| style::primary_button(ui, "Switch"))
                    .inner
                    .clicked()
                {
                    answer = Some(true);
                }
                if style::secondary_button(ui, "Cancel").clicked() {
                    answer = Some(false);
                }
            });
        });
        match answer {
            Some(true) => {
                state.confirm_switch = None;
                state.start_switch(settings, &tag);
            }
            Some(false) => state.confirm_switch = None,
            None => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Without a window.

/// Where `--setup-larp` keeps things.
pub struct HeadlessEnv {
    pub downloads: PathBuf,
    pub log_path: PathBuf,
}

/// `emu-launcher --setup-larp`: checks, and installs, updates or switches
/// larp for this PC with the saved settings (build choice, install folder),
/// writing its steps to `env.log_path`. Exit code: 0 for installed, updated or
/// up to date; 1 for a failure. `listings` are the two sources' releases lists
/// (`None`: ask git.larpcity.xyz and GitHub); `images` the running larp.exe
/// processes.
pub fn run_headless(
    settings: &Settings,
    vendor: Option<GpuVendor>,
    env: &HeadlessEnv,
    listings: Option<release::Listings>,
    images: &dyn Fn() -> Vec<PathBuf>,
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
    let flavor = settings.larp_build.resolve(vendor);
    write(&format!(
        "emu launcher {} --setup-larp",
        env!("CARGO_PKG_VERSION")
    ));
    write(&format!(
        "build: {} ({}), install folder: {}",
        flavor.label(),
        match settings.larp_build {
            LarpBuild::Auto => "automatic",
            _ => "chosen",
        },
        settings.larp_install_root().display()
    ));
    // The active install is updated in place; with none, the install folder
    // of the settings gets it (this mode cannot ask).
    match location::classify(settings) {
        Kind::Package { root } => {
            write(&format!("updating the larp install at {}", root.display()))
        }
        Kind::Source { clone, .. } => {
            write(&format!(
                "your larp is a source build at {}; it is updated with Update & build in the Setup tab, not here",
                clone.display()
            ));
            return 0;
        }
        Kind::Custom { exe } => write(&format!(
            "larp.exe is {}, not a release install; using the install folder {}",
            exe.display(),
            settings.larp_install_root().display()
        )),
        Kind::Missing { old } => write(&format!(
            "{}; installing into {}",
            location::moved_message(&old),
            settings.larp_install_root().display()
        )),
        Kind::None => write(&format!(
            "no larp found; installing into {}",
            settings.larp_install_root().display()
        )),
    }
    let request = SetupRequest {
        home: settings.larp_install_root(),
        flavor,
        prereleases: settings.larp_prereleases,
        downloads: env.downloads.clone(),
    };
    let progress = Progress::default();
    let result = release::run_setup(&request, listings, images, &progress, &mut |line| {
        write(line)
    });
    match result {
        Ok(outcome) => {
            write(&format!("ok: {}", outcome.summary()));
            0
        }
        Err(error) => {
            write(&format!("failed: {error}"));
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn info(tag: &str, flavor: Flavor, size: u64) -> ReleaseInfo {
        ReleaseInfo {
            tag: tag.into(),
            name: tag.into(),
            flavor,
            prerelease: false,
            published_at: "2026-12-05T10:00:00Z".into(),
            html_url: "https://example.invalid/r".into(),
            asset_name: "a.zip".into(),
            size,
            url: String::new(),
            source: release::Source::GitHub,
            sha256: "0".repeat(64),
            history: Vec::new(),
        }
    }

    #[test]
    fn the_primary_button_follows_the_action() {
        let latest = info("v1.1.2-amd", Flavor::Amd, 121_000_000);
        assert_eq!(
            primary_label(Some(Action::Install), Some(&latest), Flavor::Amd),
            ("Install larp v1.1.2-amd (121 MB)".to_string(), true)
        );
        assert_eq!(
            primary_label(Some(Action::Update), Some(&latest), Flavor::Amd),
            ("Update to v1.1.2-amd".to_string(), true)
        );
        assert_eq!(
            primary_label(Some(Action::Switch), Some(&latest), Flavor::Amd),
            ("Switch to the AMD build".to_string(), true)
        );
        assert_eq!(
            primary_label(Some(Action::Switch), Some(&latest), Flavor::Standard).0,
            "Switch to the standard build"
        );
        assert_eq!(
            primary_label(Some(Action::UpToDate), Some(&latest), Flavor::Amd),
            ("Up to date".to_string(), false)
        );
        assert_eq!(
            primary_label(None, None, Flavor::Amd),
            ("Find the latest larp".to_string(), true)
        );
    }

    #[test]
    fn the_included_line_lists_what_the_package_brings() {
        let all = Included {
            fsr_upscaling: true,
            fsr_frame_generation: true,
            dlss_upscaling: true,
            dlss_frame_generation: true,
            d3d12_runtime: true,
            shaders: true,
        };
        assert_eq!(
            included_text(&all),
            "Included: FSR upscaling + frame generation, DLSS upscaling + frame generation, D3D12 runtime, replacement shaders"
        );
        let some = Included {
            fsr_upscaling: true,
            fsr_frame_generation: false,
            dlss_upscaling: false,
            dlss_frame_generation: false,
            d3d12_runtime: true,
            shaders: false,
        };
        assert_eq!(
            included_text(&some),
            "Included: FSR upscaling, D3D12 runtime"
        );
        let none = Included {
            fsr_upscaling: false,
            fsr_frame_generation: false,
            dlss_upscaling: false,
            dlss_frame_generation: false,
            d3d12_runtime: false,
            shaders: false,
        };
        assert_eq!(
            included_text(&none),
            "Included: nothing found beside larp.exe"
        );
    }

    #[test]
    fn the_stage_texts_and_bars() {
        assert_eq!(
            stage_text(Stage::Downloading, 12_500_000, 121_000_000),
            "Downloading 12 / 121 MB"
        );
        assert_eq!(stage_text(Stage::Verifying, 0, 0), "Verifying…");
        assert_eq!(stage_text(Stage::Unpacking, 40, 200), "Unpacking 40 / 200");
        assert_eq!(stage_text(Stage::Done, 0, 0), "Done");
        assert_eq!(stage_text(Stage::Checking, 0, 0), "Checking…");
        assert_eq!(stage_fraction(Stage::Downloading, 50, 200), Some(0.25));
        assert_eq!(stage_fraction(Stage::Downloading, 5, 0), None);
        assert_eq!(stage_fraction(Stage::Verifying, 0, 0), None);
        assert_eq!(stage_fraction(Stage::Done, 0, 0), Some(1.0));
    }

    #[test]
    fn a_larp_exe_that_is_not_the_installed_one_is_noticed() {
        let installed = PathBuf::from(r"D:\Docs\emu-launcher\larp\bin\larp.exe");
        let mut settings = Settings::default();
        assert_eq!(
            other_larp_exe(&settings, Some(&installed)),
            None,
            "nothing chosen"
        );
        settings.larp_exe = Some(PathBuf::from(r"d:/docs/EMU-LAUNCHER/larp/bin/larp.exe"));
        assert_eq!(
            other_larp_exe(&settings, Some(&installed)),
            None,
            "the same file, any case"
        );
        settings.larp_exe = Some(PathBuf::from(r"D:\larp\target\release\larp.exe"));
        assert_eq!(
            other_larp_exe(&settings, Some(&installed)),
            Some(PathBuf::from(r"D:\larp\target\release\larp.exe"))
        );
        assert_eq!(
            other_larp_exe(&settings, None),
            None,
            "no install, nothing to switch to"
        );
    }

    #[test]
    fn a_picked_install_folder_equal_to_the_default_clears_the_choice() {
        let default = PathBuf::from(r"D:\Docs\emu-launcher\larp");
        assert_eq!(
            home_choice(PathBuf::from(r"d:\docs\emu-launcher\larp\"), &default),
            None
        );
        assert_eq!(
            home_choice(PathBuf::from(r"D:\Tools\larp"), &default),
            Some(PathBuf::from(r"D:\Tools\larp"))
        );
    }

    #[test]
    fn the_state_decides_from_the_installed_and_the_latest_release() {
        let mut settings = Settings::default();
        let mut state = InstallState {
            vendor: Some(GpuVendor::Amd),
            ..Default::default()
        };
        assert_eq!(
            state.flavor(&settings),
            Flavor::Amd,
            "automatic on an AMD card"
        );
        assert_eq!(state.action(&settings), None, "nothing known yet");
        assert_eq!(state.available(&settings), None);
        state.latest = Some(info("v1.1.2-amd", Flavor::Amd, 1));
        assert_eq!(state.action(&settings), Some(Action::Install));
        assert_eq!(state.available(&settings), None, "an install is no update");
        state.installed = Some(Installed {
            tag: "v1.1.2-amd".into(),
            build: Flavor::Amd,
            asset: String::new(),
            sha256: String::new(),
            installed_at: 0,
        });
        assert_eq!(state.action(&settings), Some(Action::UpToDate));
        assert_eq!(state.available(&settings), None);
        state.installed.as_mut().expect("installed").tag = "v1.0.11-amd".into();
        assert_eq!(state.action(&settings), Some(Action::Update));
        assert_eq!(state.available(&settings).as_deref(), Some("v1.1.2-amd"));
        // The user picks the standard build: a check for the AMD one says
        // nothing about it.
        settings.larp_build = LarpBuild::Standard;
        assert_eq!(state.flavor(&settings), Flavor::Standard);
        assert_eq!(state.action(&settings), None);
        // After a check for it: a switch.
        state.latest = Some(info("v1.1.2", Flavor::Standard, 1));
        assert_eq!(state.action(&settings), Some(Action::Switch));
        // Intel, or no GPU yet, is the standard build in automatic.
        settings.larp_build = LarpBuild::Auto;
        let other = InstallState {
            vendor: Some(GpuVendor::Other),
            ..Default::default()
        };
        assert_eq!(other.flavor(&settings), Flavor::Standard);
        assert_eq!(InstallState::default().flavor(&settings), Flavor::Standard);
    }

    #[test]
    fn tick_reads_the_install_folder_and_does_not_start_a_run_without_an_action() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("larp");
        std::fs::create_dir_all(home.join("bin").join("fsr")).expect("bin");
        std::fs::write(home.join("bin").join("larp.exe"), b"MZ").expect("exe");
        std::fs::write(home.join("BUILD.txt"), "larp v1.1.2 [NVIDIA] - x\n").expect("build");
        let mut settings = Settings {
            larp_home: Some(home.clone()),
            ..Default::default()
        };
        let mut state = InstallState::default();
        assert!(!state.tick(&mut settings, 1_800_000_000));
        assert_eq!(
            state.installed.as_ref().map(|i| i.tag.as_str()),
            Some("v1.1.2")
        );
        assert_eq!(state.installed_exe, Some(home.join("bin").join("larp.exe")));
        assert!(state.included.is_some());
        // No release known: nothing to run.
        assert!(!state.start_run(&settings));
        assert!(!state.running());
        // A finished check arrives through the channel.
        let (tx, rx) = channel();
        tx.send(Ok(info("v1.1.3", Flavor::Standard, 5_000_000)))
            .expect("sent");
        state.checking = Some(rx);
        assert!(
            state.tick(&mut settings, 1_800_000_000),
            "the last check time is saved"
        );
        assert_eq!(settings.larp_last_check, Some(1_800_000_000));
        assert_eq!(state.action(&settings), Some(Action::Update));
        // An automatic check that fails says nothing and is not remembered.
        let (tx, rx) = channel();
        tx.send(Err(ReleaseError::RateLimited(
            "try again in about 5 min".into(),
        )))
        .expect("sent");
        state.checking = Some(rx);
        state.check_manual = false;
        assert!(!state.tick(&mut settings, 1_800_000_500));
        assert_eq!(settings.larp_last_check, Some(1_800_000_000));
        assert_eq!(state.check_error, None);
        // One the user asked for says so, calmly (and is not remembered).
        let (tx, rx) = channel();
        tx.send(Err(ReleaseError::RateLimited("soon".into())))
            .expect("sent");
        state.checking = Some(rx);
        state.check_manual = true;
        assert!(!state.tick(&mut settings, 1_800_000_600));
        assert_eq!(settings.larp_last_check, Some(1_800_000_000));
        assert_eq!(state.check_error.as_deref(), Some(UNREACHABLE));
        assert_eq!(
            UNREACHABLE,
            "Couldn't reach git.larpcity.xyz, git.gtahub.st, or GitHub; try again later."
        );
    }

    /// Every text a headless pass of the section draws.
    fn drawn(state: &mut InstallState, settings: &mut Settings) -> String {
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
                install_section(ui, state, settings);
            });
            output.textures_delta.clear();
        }
        let mut lines = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut lines);
        }
        lines.join("\n")
    }

    #[test]
    fn the_section_shows_the_gpu_the_build_the_folder_and_the_one_button() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("larp");
        std::fs::create_dir_all(&home).expect("an empty install folder");
        let mut settings = Settings {
            larp_home: Some(home.clone()),
            ..Default::default()
        };
        let mut state = InstallState {
            vendor: Some(GpuVendor::Amd),
            gpu_name: Some("AMD Radeon RX 9070 XT".into()),
            scanned: true,
            ..Default::default()
        };
        state.tick(&mut settings, 0);
        // Nothing installed: it asks where, with the two buttons.
        let text = drawn(&mut state, &mut settings);
        assert!(text.lines().any(|l| l == "LARP FOR THIS PC"), "{text}");
        assert!(text.lines().any(|l| l == "GPU"), "{text}");
        assert!(text.contains("AMD Radeon RX 9070 XT"), "{text}");
        assert!(text.contains("Automatic (AMD)"), "{text}");
        assert!(text.contains("larp is not installed"), "{text}");
        assert!(text.lines().any(|l| l == "Install larp…"), "{text}");
        assert!(text.lines().any(|l| l == "I already have larp…"), "{text}");
        assert!(!text.contains("Browse folder…"), "{text}");
        state.latest = Some(info("v1.1.2-amd", Flavor::Amd, 121_000_000));
        let text = drawn(&mut state, &mut settings);
        assert!(
            text.lines()
                .any(|l| l == "Install larp v1.1.2-amd (121 MB)…"),
            "{text}"
        );
        state.latest = None;
        // A package there: the install folder row, Open folder and the other
        // larp button; nothing checked yet.
        std::fs::create_dir_all(home.join("bin")).expect("bin");
        std::fs::write(home.join("bin").join("larp.exe"), b"MZ").expect("exe");
        std::fs::write(
            home.join("BUILD.txt"),
            "larp v1.0.0 [AMD] - x
",
        )
        .expect("build");
        let text = drawn(&mut state, &mut settings);
        assert!(text.contains("Not installed"), "{text}");
        assert!(text.contains("Latest not checked yet"), "{text}");
        assert!(text.lines().any(|l| l == "Find the latest larp"), "{text}");
        assert!(
            text.contains("Use a different larp…") && text.lines().any(|l| l == "Open"),
            "{text}"
        );
        assert!(!text.contains("Browse folder…"), "{text}");
        // After a check: the install button with the size.
        state.latest = Some(info("v1.1.2-amd", Flavor::Amd, 121_000_000));
        let text = drawn(&mut state, &mut settings);
        assert!(text.contains("Latest v1.1.2-amd · 2026-12-05"), "{text}");
        assert!(text.contains("release notes"), "{text}");
        assert!(
            text.lines()
                .any(|l| l == "Install larp v1.1.2-amd (121 MB)"),
            "{text}"
        );
        // Installed and current.
        state.installed = Some(Installed {
            tag: "v1.1.2-amd".into(),
            build: Flavor::Amd,
            asset: String::new(),
            sha256: String::new(),
            installed_at: 0,
        });
        state.included = Some(Included {
            fsr_upscaling: true,
            fsr_frame_generation: true,
            dlss_upscaling: true,
            dlss_frame_generation: true,
            d3d12_runtime: true,
            shaders: true,
        });
        let text = drawn(&mut state, &mut settings);
        assert!(text.contains("Installed v1.1.2-amd (AMD)"), "{text}");
        // What is included is a row of chips.
        assert!(text.lines().any(|l| l == "Included"), "{text}");
        for chip in [
            "FSR upscaling + frame generation",
            "DLSS upscaling + frame generation",
            "D3D12 runtime",
            "replacement shaders",
        ] {
            assert!(text.lines().any(|l| l == chip), "{chip}: {text}");
        }
        assert!(text.lines().any(|l| l == "Up to date"), "{text}");
        // Another larp.exe is in use: the note and its button.
        state.installed_exe = Some(dir.path().join("larp").join("bin").join("larp.exe"));
        settings.larp_exe = Some(PathBuf::from(r"D:\larp\target\release\larp.exe"));
        let text = drawn(&mut state, &mut settings);
        assert!(text.contains("another larp.exe"), "{text}");
        assert!(text.contains("Use the installed larp"), "{text}");
        // A failure and a success line.
        state.result = Some(Err("could not reach GitHub: offline".into()));
        assert!(
            drawn(&mut state, &mut settings).contains("Failed: could not reach GitHub: offline")
        );
        state.result = Some(Ok("larp v1.1.2-amd installed (3 files)".into()));
        assert!(drawn(&mut state, &mut settings).contains("larp v1.1.2-amd installed (3 files)"));
        // A different chosen build shows its own label.
        settings.larp_build = LarpBuild::Standard;
        assert!(drawn(&mut state, &mut settings).contains(LarpBuild::Standard.label()));
    }

    /// Every build can opt into pre-releases (release candidates): the row
    /// shows for the standard, the AMD and the Intel Arc build alike. The
    /// choice goes into the setup request.
    #[test]
    fn every_build_offers_a_pre_releases_choice() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("larp");
        std::fs::create_dir_all(&home).expect("an empty install folder");
        let mut settings = Settings {
            larp_home: Some(home),
            ..Default::default()
        };
        let mut nvidia = InstallState {
            vendor: Some(GpuVendor::Nvidia),
            gpu_name: Some("NVIDIA GeForce RTX 4070".into()),
            scanned: true,
            ..Default::default()
        };
        nvidia.tick(&mut settings, 0);
        // Automatic on an NVIDIA card is the standard build: the row, off.
        assert!(!settings.larp_prereleases);
        let text = drawn(&mut nvidia, &mut settings);
        assert!(text.lines().any(|l| l == PRERELEASES_LABEL), "{text}");
        assert!(text.contains(PRERELEASES_HINT), "{text}");
        assert!(!nvidia.setup_request(&settings).prereleases);
        settings.larp_prereleases = true;
        assert!(nvidia.setup_request(&settings).prereleases);
        // The AMD build, chosen: the row too, and its request carries the
        // choice.
        settings.larp_build = LarpBuild::Amd;
        let text = drawn(&mut nvidia, &mut settings);
        assert!(text.lines().any(|l| l == PRERELEASES_LABEL), "{text}");
        assert!(text.contains(PRERELEASES_HINT), "{text}");
        assert!(nvidia.setup_request(&settings).prereleases);
        // The Intel Arc build, chosen: the row.
        settings.larp_build = LarpBuild::Arc;
        let text = drawn(&mut nvidia, &mut settings);
        assert!(text.lines().any(|l| l == PRERELEASES_LABEL), "{text}");
        assert!(text.contains(PRERELEASES_HINT), "{text}");
        assert_eq!(nvidia.setup_request(&settings).flavor, Flavor::Arc);
        // An AMD card, automatic: the row; the standard build chosen: the row.
        let mut amd = InstallState {
            vendor: Some(GpuVendor::Amd),
            gpu_name: Some("AMD Radeon RX 9070 XT".into()),
            scanned: true,
            ..Default::default()
        };
        settings.larp_build = LarpBuild::Auto;
        assert!(drawn(&mut amd, &mut settings).contains(PRERELEASES_LABEL));
        settings.larp_build = LarpBuild::Standard;
        assert!(drawn(&mut amd, &mut settings).contains(PRERELEASES_LABEL));
        // An Intel card, automatic: the Intel Arc build, the row too.
        let mut intel = InstallState {
            vendor: Some(GpuVendor::Intel),
            gpu_name: Some("Intel Arc B580".into()),
            scanned: true,
            ..Default::default()
        };
        settings.larp_build = LarpBuild::Auto;
        assert_eq!(intel.flavor(&settings), Flavor::Arc);
        let text = drawn(&mut intel, &mut settings);
        assert!(text.contains(PRERELEASES_LABEL), "{text}");
        assert!(text.contains("Automatic (Intel Arc)"), "{text}");
    }

    /// A build with no stable release (Intel Arc for now) is offered its newest
    /// test build while the choice is off, and the tab says so; with the
    /// choice on, or a stable release offered, it says nothing.
    #[test]
    fn a_test_build_offered_without_the_choice_is_explained() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("larp");
        std::fs::create_dir_all(&home).expect("an empty install folder");
        let mut settings = Settings {
            larp_home: Some(home),
            larp_build: LarpBuild::Arc,
            ..Default::default()
        };
        let mut state = InstallState {
            vendor: Some(GpuVendor::Intel),
            gpu_name: Some("Intel Arc B580".into()),
            scanned: true,
            ..Default::default()
        };
        let mut arc_rc = info("v1.3.1-arc-rc.4", Flavor::Arc, 121_000_000);
        arc_rc.prerelease = true;
        state.latest = Some(arc_rc.clone());
        assert!(!settings.larp_prereleases);
        let text = drawn(&mut state, &mut settings);
        assert!(text.lines().any(|l| l == PRERELEASES_LABEL), "{text}");
        assert!(
            text.contains("No stable Intel Arc release yet; offering the newest test build."),
            "{text}"
        );
        assert_eq!(
            no_stable_line(Flavor::Arc),
            "No stable Intel Arc release yet; offering the newest test build."
        );
        // The choice on: the test build is what was asked for.
        settings.larp_prereleases = true;
        let text = drawn(&mut state, &mut settings);
        assert!(!text.contains("No stable"), "{text}");
        // A stable release offered: nothing to explain.
        settings.larp_prereleases = false;
        state.latest = Some(info("v1.3.0-arc", Flavor::Arc, 121_000_000));
        let text = drawn(&mut state, &mut settings);
        assert!(!text.contains("No stable"), "{text}");
        // Nothing checked yet: nothing to explain.
        state.latest = None;
        let text = drawn(&mut state, &mut settings);
        assert!(!text.contains("No stable"), "{text}");
        // A release found for another build is not this build's offer.
        state.latest = Some(arc_rc);
        settings.larp_build = LarpBuild::Amd;
        let text = drawn(&mut state, &mut settings);
        assert!(!text.contains("No stable"), "{text}");
    }

    #[test]
    fn a_running_setup_shows_its_progress_and_a_cancel_button() {
        let mut settings = Settings::default();
        let mut state = InstallState::default();
        let progress = Arc::new(Progress::default());
        progress.set_stage(Stage::Downloading);
        progress.set_total(121_000_000);
        progress.add_done(24_000_000);
        let (_tx, rx) = channel();
        state.run = Some(Run {
            progress,
            rx,
            log: Arc::new(Mutex::new(Vec::new())),
            switching: None,
        });
        let text = drawn(&mut state, &mut settings);
        assert!(text.contains("Downloading 24 / 121 MB"), "{text}");
        assert!(text.lines().any(|l| l == "Cancel"), "{text}");
        assert!(
            !text.contains("Check now"),
            "no second action while it runs: {text}"
        );
        state.cancel();
        assert!(
            state
                .run
                .as_ref()
                .is_some_and(|r| r.progress.is_cancelled())
        );
    }

    #[test]
    fn the_headless_setup_installs_then_reports_up_to_date_and_logs_its_steps() {
        let dir = tempfile::tempdir().expect("a temp dir");
        // A package zip, already in the downloads folder with its digest.
        let zip_path = dir.path().join("pkg.zip");
        {
            let mut writer = zip::ZipWriter::new(std::fs::File::create(&zip_path).expect("zip"));
            for (name, content) in [
                ("Larp/BUILD.txt", "larp v1.1.2 [NVIDIA] - x\n"),
                ("Larp/bin/larp.exe", "MZ"),
                ("Larp/bin/dlss/nvngx_dlss.dll", "d"),
            ] {
                writer
                    .start_file(name, zip::write::SimpleFileOptions::default())
                    .expect("entry");
                writer.write_all(content.as_bytes()).expect("content");
            }
            writer.finish().expect("finished");
        }
        let digest = release::sha256_file(&zip_path).expect("hash");
        let downloads = dir.path().join("downloads");
        std::fs::create_dir_all(&downloads).expect("downloads");
        std::fs::copy(
            &zip_path,
            downloads.join("larp-v1.1.2-windows-nvidia-FULL.zip"),
        )
        .expect("copy");
        let json = format!(
            r#"[{{"tag_name":"v1.1.2","prerelease":false,"draft":false,"published_at":"2026-12-05T10:00:00Z",
            "assets":[{{"name":"larp-v1.1.2-windows-nvidia-FULL.zip","size":1,
            "browser_download_url":"https://example.invalid/x","digest":"sha256:{digest}"}}]}}]"#
        );
        let settings = Settings {
            larp_home: Some(dir.path().join("home")),
            ..Default::default()
        };
        let env = HeadlessEnv {
            downloads,
            log_path: dir.path().join("logs").join("larp").join("setup-test.log"),
        };
        // A card of another make: automatic means the standard build. Exit 0.
        let code = run_headless(
            &settings,
            Some(GpuVendor::Other),
            &env,
            Some(release::Listings::github_only(json.clone())),
            &Vec::new,
        );
        assert_eq!(code, 0);
        assert!(
            dir.path()
                .join("home")
                .join("bin")
                .join("larp.exe")
                .is_file()
        );
        let log = std::fs::read_to_string(&env.log_path).expect("the log");
        assert!(
            log.contains("--setup-larp") && log.contains("standard (automatic)"),
            "{log}"
        );
        assert!(log.contains("ok: larp v1.1.2 installed"), "{log}");
        // Again: up to date, exit 0.
        assert_eq!(
            run_headless(
                &settings,
                Some(GpuVendor::Other),
                &env,
                Some(release::Listings::github_only(json.clone())),
                &Vec::new
            ),
            0
        );
        assert!(
            std::fs::read_to_string(&env.log_path)
                .expect("log")
                .contains("up to date")
        );
        // larp running: refused, exit 1, the reason in the log.
        let other_home = Settings {
            larp_home: Some(dir.path().join("home")),
            larp_build: LarpBuild::Standard,
            ..Default::default()
        };
        let running = vec![dir.path().join("home").join("bin").join("larp.exe")];
        // (The first run removed the downloaded zip; put it back.)
        std::fs::copy(
            &zip_path,
            env.downloads.join("larp-v1.1.2-windows-nvidia-FULL.zip"),
        )
        .expect("copy again");
        std::fs::write(
            dir.path().join("home").join(release::MARKER_NAME),
            "tag = \"v1.0.0\"\nbuild = \"Standard\"\n",
        )
        .expect("an older marker");
        assert_eq!(
            run_headless(
                &other_home,
                None,
                &env,
                Some(release::Listings::github_only(json.clone())),
                &move || running.clone()
            ),
            1
        );
        assert!(
            std::fs::read_to_string(&env.log_path)
                .expect("log")
                .contains("failed: larp is running")
        );
        // A releases answer that is not JSON: exit 1.
        assert_eq!(
            run_headless(
                &settings,
                None,
                &env,
                Some(release::Listings::github_only("nope")),
                &Vec::new
            ),
            1
        );
        assert!(
            std::fs::read_to_string(&env.log_path)
                .expect("log")
                .contains("failed: unexpected answer")
        );
    }

    // -- where larp goes ------------------------------------------------------------------

    /// A releases list for the standard build at `tag`, whose zip (with the
    /// package's folder layout) is already in `downloads`.
    fn release_with_zip(dir: &Path, tag: &str) -> (String, PathBuf) {
        let zip_path = dir.join("pkg.zip");
        {
            let mut writer = zip::ZipWriter::new(std::fs::File::create(&zip_path).expect("zip"));
            for (name, content) in [
                ("Larp/BUILD.txt", format!("larp {tag} [NVIDIA] - x\n")),
                ("Larp/bin/larp.exe", "MZ new".to_string()),
            ] {
                writer
                    .start_file(name, zip::write::SimpleFileOptions::default())
                    .expect("entry");
                writer.write_all(content.as_bytes()).expect("content");
            }
            writer.finish().expect("finished");
        }
        let digest = release::sha256_file(&zip_path).expect("hash");
        let downloads = dir.join("downloads");
        std::fs::create_dir_all(&downloads).expect("downloads");
        std::fs::copy(
            &zip_path,
            downloads.join(format!("larp-{tag}-windows-nvidia-FULL.zip")),
        )
        .expect("copy");
        let json = format!(
            r#"[{{"tag_name":"{tag}","prerelease":false,"draft":false,"published_at":"2026-12-05T10:00:00Z",
            "assets":[{{"name":"larp-{tag}-windows-nvidia-FULL.zip","size":1,
            "browser_download_url":"https://example.invalid/x","digest":"sha256:{digest}"}}]}}]"#
        );
        (json, downloads)
    }

    /// An installed package (standard build) at `root` with a cache.
    fn installed_package(root: &Path, tag: &str) {
        std::fs::create_dir_all(root.join("bin")).expect("bin");
        std::fs::create_dir_all(root.join("cache")).expect("cache");
        std::fs::write(root.join("bin").join("larp.exe"), b"MZ old").expect("exe");
        std::fs::write(root.join("cache").join("keep.txt"), b"shaders").expect("cache");
        std::fs::write(root.join("BUILD.txt"), format!("larp {tag} [NVIDIA] - x\n"))
            .expect("build");
    }

    #[test]
    fn a_run_targets_the_install_that_was_moved_and_updates_it_in_place() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let moved = dir.path().join("friend").join("Larp");
        installed_package(&moved, "v1.0.0");
        // The launcher is pointed at the moved larp.exe; larp_home is the
        // (empty) default.
        let default_home = dir.path().join("default-home");
        let settings = Settings {
            larp_exe: Some(moved.join("bin").join("larp.exe")),
            larp_home: Some(default_home.clone()),
            ..Default::default()
        };
        let mut state = InstallState::default();
        let mut settings_mut = settings.clone();
        state.tick(&mut settings_mut, 0);
        assert_eq!(
            state.installed.as_ref().map(|i| i.tag.as_str()),
            Some("v1.0.0")
        );
        // A newer release: the action is an Update, aimed at the moved root.
        state.latest = Some(info("v1.1.2", Flavor::Standard, 1));
        assert_eq!(state.action(&settings), Some(Action::Update));
        assert_eq!(state.setup_request(&settings).home, moved);
        // The engine, with the zip already downloaded: the moved root is
        // updated, its cache stays, and no second copy appears.
        let (json, downloads) = release_with_zip(dir.path(), "v1.1.2");
        let request = SetupRequest {
            downloads,
            flavor: Flavor::Standard,
            ..state.setup_request(&settings)
        };
        let outcome = release::run_setup(
            &request,
            Some(release::Listings::github_only(json)),
            &Vec::new,
            &Progress::default(),
            &mut |_| {},
        )
        .expect("updated");
        assert!(
            matches!(&outcome, Outcome::Updated { from, tag, .. } if from == "v1.0.0" && tag == "v1.1.2"),
            "{outcome:?}"
        );
        assert_eq!(
            std::fs::read(moved.join("bin").join("larp.exe")).expect("exe"),
            b"MZ new"
        );
        assert_eq!(
            std::fs::read(moved.join("cache").join("keep.txt")).expect("cache"),
            b"shaders",
            "the cache next to it stays"
        );
        assert!(
            !default_home.exists(),
            "nothing was installed in the default home"
        );
    }

    #[test]
    fn a_source_build_has_no_download_action_and_no_badge() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let clone = dir.path().join("larp-src");
        std::fs::create_dir_all(clone.join(".git")).expect("git");
        std::fs::write(clone.join(".larp-root"), b"").expect("root");
        std::fs::create_dir_all(clone.join("target").join("release")).expect("release");
        std::fs::write(clone.join("target").join("release").join("larp.exe"), b"MZ").expect("exe");
        let mut settings = Settings {
            larp_exe: Some(clone.join("target").join("release").join("larp.exe")),
            larp_repo: Some(clone.clone()),
            larp_home: Some(dir.path().join("official")),
            ..Default::default()
        };
        let mut state = InstallState {
            vendor: Some(GpuVendor::Amd),
            scanned: true,
            latest: Some(info("v1.1.5-amd", Flavor::Amd, 1)),
            ..Default::default()
        };
        state.tick(&mut settings, 0);
        assert!(state.source_active);
        assert_eq!(state.action(&settings), None);
        assert_eq!(state.available(&settings), None);
        assert!(!state.start_run(&settings), "never installs over the clone");
        // The card says what it is and offers the switch, not the download.
        let text = drawn(&mut state, &mut settings);
        assert!(
            text.contains(&format!(
                "Your larp is a source build at {}",
                clone.display()
            )),
            "{text}"
        );
        assert!(
            text.lines()
                .any(|l| l == "Switch to the official download…"),
            "{text}"
        );
        assert!(
            !text.lines().any(|l| l.starts_with("Install larp")),
            "{text}"
        );
    }

    #[test]
    fn the_picked_folders_are_applied_by_their_rules() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let mut settings = Settings {
            larp_exe: Some(dir.path().join("stale").join("larp.exe")),
            ..Default::default()
        };
        let mut state = InstallState::default();
        // Install here: an empty folder.
        let empty = dir.path().join("empty");
        assert!(state.picked(Pick::InstallHere, &empty, &mut settings));
        assert_eq!(settings.larp_home.as_deref(), Some(empty.as_path()));
        assert_eq!(settings.larp_exe, None, "the stale exe is forgotten");
        assert!(
            state.pending_run,
            "the run goes on once the release is known"
        );
        assert!(empty.is_dir());
        // Install here: not empty and not larp -> Larp inside, with the note.
        let busy = dir.path().join("Games");
        std::fs::create_dir_all(&busy).expect("busy");
        std::fs::write(busy.join("x.txt"), b"x").expect("file");
        assert!(state.picked(Pick::InstallHere, &busy, &mut settings));
        assert_eq!(settings.larp_home, Some(busy.join("Larp")));
        let note = state.message.clone().expect("a note").1;
        assert!(note.contains("is not empty, so larp goes into"), "{note}");
        // A clone is refused: nothing changes.
        let clone = dir.path().join("src");
        std::fs::create_dir_all(clone.join(".git")).expect("git");
        std::fs::write(clone.join(".larp-root"), b"").expect("root");
        let before = settings.larp_home.clone();
        assert!(!state.picked(Pick::InstallHere, &clone, &mut settings));
        assert_eq!(settings.larp_home, before);
        assert!(matches!(state.message, Some((Tone::Bad, _))));
        // I already have larp: a package root is used, a folder with no larp
        // gives a clear message.
        let root = dir.path().join("friend").join("Larp");
        installed_package(&root, "v1.1.2");
        assert!(state.picked(Pick::HaveLarp, &dir.path().join("friend"), &mut settings));
        assert_eq!(settings.larp_home.as_deref(), Some(root.as_path()));
        assert_eq!(settings.larp_install_root(), root);
        let nothing = dir.path().join("photos");
        std::fs::create_dir_all(&nothing).expect("photos");
        assert!(!state.picked(Pick::HaveLarp, &nothing, &mut settings));
        assert!(
            state
                .message
                .as_ref()
                .is_some_and(|(_, text)| text.starts_with("No larp found in")),
            "{:?}",
            state.message
        );
        // A find from the scan.
        let found = Candidate {
            root: root.clone(),
            tag: "v1.1.2".into(),
            build: Flavor::Standard,
        };
        let mut other = Settings::default();
        state.use_candidate(&mut other, &found);
        assert_eq!(other.larp_home.as_deref(), Some(root.as_path()));
    }

    #[test]
    fn nothing_set_shows_the_finds_and_a_moved_larp_says_so() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let mut settings = Settings {
            larp_home: Some(dir.path().join("moved-home")),
            ..Default::default()
        };
        let mut state = InstallState {
            vendor: Some(GpuVendor::Amd),
            scanned: true,
            detected: Some(vec![Candidate {
                root: dir.path().join("Downloads").join("Larp"),
                tag: "v1.1.2-amd".into(),
                build: Flavor::Amd,
            }]),
            ..Default::default()
        };
        // The install folder is gone: moved or deleted, with the two buttons
        // and the find.
        let text = drawn(&mut state, &mut settings);
        assert!(
            text.contains(&format!(
                "larp was moved or deleted: {}",
                dir.path().join("moved-home").display()
            )),
            "{text}"
        );
        assert!(text.lines().any(|l| l == "Find it…"), "{text}");
        assert!(text.lines().any(|l| l == "Install again…"), "{text}");
        assert!(
            text.contains(&format!(
                "Found larp v1.1.2-amd (AMD) at {}",
                dir.path().join("Downloads").join("Larp").display()
            )),
            "{text}"
        );
        assert!(text.lines().any(|l| l == "Use this one"), "{text}");
        // Not set at all: the first-install buttons and the same finds.
        let mut fresh = Settings {
            larp_home: Some({
                let home = dir.path().join("fresh");
                std::fs::create_dir_all(&home).expect("home");
                home
            }),
            ..Default::default()
        };
        let text = drawn(&mut state, &mut fresh);
        assert!(text.lines().any(|l| l == "Install larp…"), "{text}");
        assert!(text.lines().any(|l| l == "I already have larp…"), "{text}");
        assert!(text.lines().any(|l| l == "Use this one"), "{text}");
    }

    #[test]
    fn the_headless_target_is_the_active_install_else_the_install_folder() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let (json, downloads) = release_with_zip(dir.path(), "v1.1.2");
        let env = HeadlessEnv {
            downloads,
            log_path: dir.path().join("logs").join("setup.log"),
        };
        let run = |settings: &Settings| {
            // (A finished install removes its download: put it back.)
            std::fs::copy(
                dir.path().join("pkg.zip"),
                env.downloads.join("larp-v1.1.2-windows-nvidia-FULL.zip"),
            )
            .expect("the download is in place");
            let code = run_headless(
                settings,
                Some(GpuVendor::Other),
                &env,
                Some(release::Listings::github_only(json.clone())),
                &Vec::new,
            );
            (
                code,
                std::fs::read_to_string(&env.log_path).expect("the log"),
            )
        };
        // An install elsewhere is the one updated.
        let moved = dir.path().join("friend").join("Larp");
        installed_package(&moved, "v1.0.0");
        let default_home = dir.path().join("default");
        let settings = Settings {
            larp_exe: Some(moved.join("bin").join("larp.exe")),
            larp_home: Some(default_home.clone()),
            ..Default::default()
        };
        let (code, log) = run(&settings);
        assert_eq!(code, 0, "{log}");
        assert!(
            log.contains(&format!("updating the larp install at {}", moved.display())),
            "{log}"
        );
        assert!(log.contains("larp updated from v1.0.0 to v1.1.2"), "{log}");
        assert!(!default_home.exists());
        // Nothing found: it installs into the install folder and says so.
        let home = dir.path().join("fresh-home");
        std::fs::create_dir_all(&home).expect("an empty install folder");
        let (code, log) = run(&Settings {
            larp_home: Some(home.clone()),
            ..Default::default()
        });
        assert_eq!(code, 0, "{log}");
        assert!(
            log.contains(&format!(
                "no larp found; installing into {}",
                home.display()
            )),
            "{log}"
        );
        assert!(home.join("bin").join("larp.exe").is_file());
        // A source build is left alone.
        let clone = dir.path().join("src");
        std::fs::create_dir_all(clone.join(".git")).expect("git");
        std::fs::write(clone.join(".larp-root"), b"").expect("root");
        let (code, log) = run(&Settings {
            larp_repo: Some(clone.clone()),
            larp_home: Some(dir.path().join("elsewhere")),
            ..Default::default()
        });
        assert_eq!(code, 0, "{log}");
        assert!(log.contains("your larp is a source build"), "{log}");
        assert!(!dir.path().join("elsewhere").exists());
    }

    // -- update checks fail silently -------------------------------------------------------

    fn settings_with_install(dir: &Path) -> Settings {
        let home = dir.join("larp");
        std::fs::create_dir_all(home.join("bin")).expect("bin");
        std::fs::write(home.join("bin").join("larp.exe"), b"MZ").expect("exe");
        std::fs::write(home.join("BUILD.txt"), "larp v1.0.0-amd [AMD] - x\n").expect("build");
        Settings {
            larp_home: Some(home),
            larp_build: LarpBuild::Amd,
            larp_last_check: Some(1_000),
            ..Default::default()
        }
    }

    fn send_check(
        state: &mut InstallState,
        result: Result<ReleaseInfo, ReleaseError>,
        manual: bool,
    ) {
        let (tx, rx) = channel();
        tx.send(result).expect("sent");
        state.checking = Some(rx);
        state.check_manual = manual;
    }

    #[test]
    fn an_automatic_check_that_fails_shows_nothing_and_is_not_remembered() {
        for error in [
            ReleaseError::Network("dns error".into()),
            ReleaseError::Network("tls handshake failed".into()),
            ReleaseError::Http(404),
            ReleaseError::Http(403),
            ReleaseError::Http(429),
            ReleaseError::RateLimited("try again in about 5 min".into()),
            ReleaseError::Parse("expected value".into()),
            ReleaseError::Remote {
                source: release::Source::LarpCity,
                why: "could not reach git.larpcity.xyz: dns error".into(),
            },
        ] {
            let dir = tempfile::tempdir().expect("a temp dir");
            let mut settings = settings_with_install(dir.path());
            let mut state = InstallState {
                vendor: Some(GpuVendor::Amd),
                scanned: true,
                ..Default::default()
            };
            state.tick(&mut settings, 5_000);
            send_check(&mut state, Err(error.clone()), false);
            assert!(
                !state.tick(&mut settings, 5_000),
                "{error:?}: nothing to save"
            );
            // No error line, no badge, no pop-up, the old check time stays.
            assert_eq!(state.check_error, None, "{error:?}");
            assert_eq!(state.available(&settings), None, "{error:?}");
            assert!(crate::update_popup::larp_offer(&state, &settings).is_none());
            assert_eq!(settings.larp_last_check, Some(1_000), "{error:?}");
            let text = drawn(&mut state, &mut settings);
            assert!(!text.contains("GitHub"), "{error:?}: {text}");
            assert!(!text.contains("Failed"), "{error:?}: {text}");
            assert!(
                text.contains("Installed v1.0.0-amd (AMD)"),
                "the last known state stays: {text}"
            );
            assert!(text.contains("Latest not checked yet"), "{text}");
        }
    }

    #[test]
    fn a_failed_automatic_check_keeps_what_the_last_good_one_found() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let mut settings = settings_with_install(dir.path());
        let mut state = InstallState {
            vendor: Some(GpuVendor::Amd),
            scanned: true,
            ..Default::default()
        };
        state.tick(&mut settings, 5_000);
        send_check(&mut state, Ok(info("v1.1.5-amd", Flavor::Amd, 1)), false);
        assert!(state.tick(&mut settings, 5_000));
        assert_eq!(settings.larp_last_check, Some(5_000));
        assert_eq!(state.available(&settings).as_deref(), Some("v1.1.5-amd"));
        // The next automatic check fails: the update stays offered, silently.
        send_check(
            &mut state,
            Err(ReleaseError::Network("offline".into())),
            false,
        );
        state.tick(&mut settings, 9_000);
        assert_eq!(state.check_error, None);
        assert_eq!(state.available(&settings).as_deref(), Some("v1.1.5-amd"));
        assert_eq!(settings.larp_last_check, Some(5_000));
    }

    #[test]
    fn a_check_the_user_asked_for_says_so_calmly_and_a_later_good_one_works() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let mut settings = settings_with_install(dir.path());
        let mut state = InstallState {
            vendor: Some(GpuVendor::Amd),
            scanned: true,
            ..Default::default()
        };
        state.tick(&mut settings, 5_000);
        for error in [
            ReleaseError::Network("offline".into()),
            ReleaseError::Http(404),
            ReleaseError::RateLimited("soon".into()),
            ReleaseError::Parse("x".into()),
            ReleaseError::Remote {
                source: release::Source::LarpCity,
                why: "git.larpcity.xyz answered with HTTP 502".into(),
            },
        ] {
            send_check(&mut state, Err(error), true);
            state.tick(&mut settings, 6_000);
            assert_eq!(
                state.check_error.as_deref(),
                Some("Couldn't reach git.larpcity.xyz, git.gtahub.st, or GitHub; try again later.")
            );
            assert_eq!(
                settings.larp_last_check,
                Some(1_000),
                "a failure is not a check"
            );
            let text = drawn(&mut state, &mut settings);
            assert!(
                text.contains(
                    "Couldn't reach git.larpcity.xyz, git.gtahub.st, or GitHub; try again later."
                ),
                "{text}"
            );
        }
        // Then a good one: the line goes, the time is kept, the update shows.
        send_check(&mut state, Ok(info("v1.1.5-amd", Flavor::Amd, 1)), true);
        assert!(state.tick(&mut settings, 7_000));
        assert_eq!(state.check_error, None);
        assert_eq!(settings.larp_last_check, Some(7_000));
        assert_eq!(state.available(&settings).as_deref(), Some("v1.1.5-amd"));
        // A download that fails the same way reads the same, muted.
        let (tx, rx) = channel();
        tx.send(Err(ReleaseError::Network("reset".into())))
            .expect("sent");
        state.run = Some(Run {
            progress: Arc::new(Progress::default()),
            rx,
            log: Arc::new(Mutex::new(Vec::new())),
            switching: None,
        });
        state.tick(&mut settings, 7_100);
        assert_eq!(state.result, Some(Err(UNREACHABLE.to_string())));
        let text = drawn(&mut state, &mut settings);
        assert!(
            text.contains(UNREACHABLE) && !text.contains("Failed"),
            "{text}"
        );
        // A cause that is not about reaching a server is still told.
        assert!(
            calm_error(&ReleaseError::DigestMismatch {
                expected: "a".into(),
                got: "b".into()
            })
            .starts_with("the download is not the expected file")
        );
    }

    /// A kept version, laid out the way the store keeps it.
    fn keep(home: &Path, tag: &str, build: &str, saved_at: u64, bytes: u64) {
        let folder = home.join(release::VERSIONS_DIR).join(tag);
        std::fs::create_dir_all(folder.join("bin")).expect("bin");
        std::fs::write(folder.join("bin").join("larp.exe"), format!("MZ {tag}")).expect("exe");
        std::fs::write(
            folder.join("version.toml"),
            format!(
                "tag = \"{tag}\"\nbuild = \"{build}\"\nsaved_at = {saved_at}\nbytes = {bytes}\n"
            ),
        )
        .expect("version.toml");
    }

    /// Every text a headless pass of the kept versions draws.
    fn drawn_versions(state: &mut InstallState, settings: &Settings) -> String {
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
                versions_section(ui, state, settings);
            });
            output.textures_delta.clear();
        }
        let mut lines = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut lines);
        }
        lines.join("\n")
    }

    #[test]
    fn the_kept_versions_are_listed_with_a_switch_button_each() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let settings = settings_with_install(dir.path());
        let home = settings.larp_home.clone().expect("home");
        let mut state = InstallState::default();
        state.tick(&mut settings.clone(), 0);
        // None kept: the muted explanation, no buttons.
        let text = drawn_versions(&mut state, &settings);
        assert!(
            text.lines().any(|l| l == "OTHER VERSIONS ON THIS PC"),
            "{text}"
        );
        assert!(text.contains(NO_KEPT_VERSIONS), "{text}");
        assert!(!text.contains("Switch to"), "{text}");
        // Two kept, the newest saved first.
        keep(&home, "v0.9.0-amd", "Amd", 1_780_000_000, 120_500_000);
        keep(&home, "v0.8.0", "Standard", 1_770_000_000, 99_000_000);
        state.tick(&mut settings.clone(), 0);
        state.home_seen = None;
        state.tick(&mut settings.clone(), 0);
        assert_eq!(state.kept.len(), 2);
        let text = drawn_versions(&mut state, &settings);
        assert!(!text.contains(NO_KEPT_VERSIONS), "{text}");
        let lines: Vec<&str> = text.lines().collect();
        let (new, old) = (
            lines.iter().position(|l| *l == "v0.9.0-amd").expect("new"),
            lines.iter().position(|l| *l == "v0.8.0").expect("old"),
        );
        assert!(new < old, "{text}");
        assert!(
            lines.contains(&"AMD") && lines.contains(&"Standard"),
            "{text}"
        );
        assert!(
            text.contains(" · 121 MB") && text.contains(" · 99 MB"),
            "{text}"
        );
        assert!(
            text.contains("saved 2026-05-") || text.contains("saved 2026-06-"),
            "{text}"
        );
        assert_eq!(
            lines.iter().filter(|l| **l == "Switch to").count(),
            2,
            "{text}"
        );
        // No larp install (a source build): nothing is drawn.
        let none = Settings {
            larp_home: Some(dir.path().join("elsewhere")),
            ..Default::default()
        };
        assert_eq!(drawn_versions(&mut state, &none), "");
    }

    #[test]
    fn the_dates_and_sizes_read_short() {
        assert_eq!(date_text(0, 0), "1970-01-01");
        assert_eq!(date_text(1_785_000_000, 0), "2026-07-25");
        assert_eq!(date_text(1_785_000_000, 8 * 3600), "2026-07-26");
        assert_eq!(size_text(121_000_000), "121 MB");
        assert_eq!(size_text(120_000_001), "121 MB");
        assert_eq!(build_label(Flavor::Amd), "AMD");
        assert_eq!(build_label(Flavor::Standard), "Standard");
    }

    #[test]
    fn a_switch_asks_first_and_is_blocked_while_larp_runs_or_a_setup_does() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let mut settings = settings_with_install(dir.path());
        let home = settings.larp_home.clone().expect("home");
        keep(&home, "v0.9.0-amd", "Amd", 1_780_000_000, 1_000_000);
        let mut state = InstallState::default();
        state.tick(&mut settings, 0);
        assert_eq!(state.switch_blocked(), None);
        // The confirmation.
        state.confirm_switch = Some("v0.9.0-amd".into());
        let text = drawn_versions(&mut state, &settings);
        assert!(text.contains("Switch larp to v0.9.0-amd?"), "{text}");
        assert!(text.contains(SWITCH_WARNING), "{text}");
        assert!(text.lines().any(|l| l == "Switch"), "{text}");
        assert!(text.lines().any(|l| l == "Cancel"), "{text}");
        // larp runs: no switch, with the reason.
        state.larp_running = true;
        assert_eq!(state.switch_blocked(), Some("Close larp first"));
        assert!(!state.start_switch(&settings, "v0.9.0-amd"));
        assert!(!state.running());
        state.larp_running = false;
        // A setup runs: the same.
        let (_tx, rx) = channel();
        state.run = Some(Run {
            progress: Arc::new(Progress::default()),
            rx,
            log: Arc::new(Mutex::new(Vec::new())),
            switching: None,
        });
        assert!(state.switch_blocked().is_some());
        assert!(!state.start_switch(&settings, "v0.9.0-amd"));
        assert_eq!(read_tag(&home), "v1.0.0-amd");
    }

    fn read_tag(home: &Path) -> String {
        release::read_installed(home).expect("installed").tag
    }

    #[test]
    fn a_switch_runs_off_the_ui_thread_and_does_what_an_install_does_after() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let mut settings = settings_with_install(dir.path());
        let home = settings.larp_home.clone().expect("home");
        keep(&home, "v0.9.0-amd", "Amd", 1_780_000_000, 1_000_000);
        std::fs::write(home.join("options.ini"), "my options").expect("options");
        let mut state = InstallState::default();
        state.tick(&mut settings, 0);
        assert_eq!(state.kept.len(), 1);
        assert!(state.start_switch(&settings, "v0.9.0-amd"));
        assert_eq!(state.switching(), Some("v0.9.0-amd"));
        assert!(state.progress().is_none(), "no progress bar for a switch");
        let text = drawn(&mut state, &mut settings);
        assert!(text.contains("Switching to v0.9.0-amd…"), "{text}");
        let mut saved = false;
        for _ in 0..500 {
            saved |= state.tick(&mut settings, 9_000);
            if !state.running() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!state.running(), "the switch finished");
        assert_eq!(
            state.result,
            Some(Ok("larp switched from v1.0.0-amd to v0.9.0-amd".to_string()))
        );
        // The same follow-ups as an install: the finish is flagged, the state
        // is read again, and the pop-up does not offer the old tag again.
        assert!(state.finished_ok);
        assert!(saved);
        assert_eq!(settings.larp_skipped_tag.as_deref(), Some("v1.0.0-amd"));
        state.tick(&mut settings, 9_001);
        assert_eq!(
            state.installed.as_ref().map(|i| i.tag.as_str()),
            Some("v0.9.0-amd")
        );
        let kept: Vec<&str> = state.kept.iter().map(|k| k.tag.as_str()).collect();
        assert_eq!(kept, ["v1.0.0-amd"], "the one it left is kept now");
        assert_eq!(
            std::fs::read_to_string(home.join("options.ini")).expect("options"),
            "my options"
        );
    }
}
