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

use crate::larp_release::{
    self as release, Action, Flavor, Included, Installed, Outcome, Progress, ReleaseError,
    ReleaseInfo, SetupRequest, Stage,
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

/// What the installed package brings, as one line.
pub fn included_text(included: &Included) -> String {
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
    /// The last run's result line (good) or error.
    pub result: Option<Result<String, String>>,
    /// The log of the last run.
    pub log: Vec<String>,
    checking: Option<Receiver<Result<ReleaseInfo, ReleaseError>>>,
    run: Option<Run>,
    browse: Option<Receiver<Option<PathBuf>>>,
    last_read: Option<std::time::Instant>,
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

    /// The running setup's stage and counts, for a progress bar.
    pub fn progress(&self) -> Option<(Stage, u64, u64)> {
        let run = self.run.as_ref()?;
        let (done, total) = run.progress.counts();
        Some((run.progress.stage(), done, total))
    }

    /// What to do about the installed larp, once the newest release for the
    /// chosen build is known.
    pub fn action(&self, settings: &Settings) -> Option<Action> {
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
    }

    /// Asks GitHub for the newest release of the chosen build (on a thread).
    pub fn start_check(&mut self, settings: &Settings) {
        if self.checking.is_some() || self.run.is_some() {
            return;
        }
        let flavor = self.flavor(settings);
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(release::check_latest(flavor));
        });
        self.checking = Some(rx);
    }

    /// Starts the install, update or switch the tab offers, when it offers
    /// one. Returns false when there is nothing to do.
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
        let request = SetupRequest {
            home: settings.larp_home_dir(),
            flavor: self.flavor(settings),
            downloads: settings::base_dir().join("downloads"),
        };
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
        self.run = Some(Run { progress, rx, log });
        true
    }

    /// Cancels a running setup (it stops while downloading or unpacking).
    pub fn cancel(&mut self) {
        if let Some(run) = &self.run {
            run.progress.cancel();
        }
    }

    fn start_browse(&mut self) {
        if self.browse.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let _ = std::thread::Builder::new()
            .name("emu-browse-home".into())
            .spawn(move || {
                let picked = rfd::FileDialog::new()
                    .set_title("Pick the folder larp is installed in")
                    .pick_folder();
                let _ = tx.send(picked);
            });
        self.browse = Some(rx);
    }

    /// Collects finished work. Returns whether settings.toml changed (the
    /// last-check time, a picked install folder).
    pub fn tick(&mut self, settings: &mut Settings, now_unix: u64) -> bool {
        let mut save = false;
        // The install folder, read at most once a second and after a run.
        let home = settings.larp_home_dir();
        let stale = self
            .last_read
            .is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(1));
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
                    self.check_error = Some(error.to_string());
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
                    self.result = Some(match result {
                        Ok(outcome) => Ok(outcome.summary()),
                        Err(error) => Err(error.to_string()),
                    });
                    self.run = None;
                    // What is installed has changed: read it again now.
                    self.home_seen = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.run = None,
            }
        }
        if let Some(rx) = &self.browse {
            match rx.try_recv() {
                Ok(Some(picked)) => {
                    settings.larp_home = home_choice(picked, &settings::larp_home());
                    self.browse = None;
                    save = true;
                }
                Ok(None) | Err(TryRecvError::Disconnected) => self.browse = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        save
    }

    /// Wants repaints while something runs.
    pub fn busy(&self) -> bool {
        self.checking.is_some() || self.run.is_some()
    }
}

// ---------------------------------------------------------------------------
// Drawing.

fn small(ui: &mut egui::Ui, text: impl Into<String>, tone: Tone) {
    let color = tone.color(ui);
    ui.add(egui::Label::new(egui::RichText::new(text.into()).size(11.0).color(color)).wrap());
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

/// Draws "larp for this PC". Returns whether settings.toml has to be saved.
pub fn install_section(
    ui: &mut egui::Ui,
    state: &mut InstallState,
    settings: &mut Settings,
) -> bool {
    let mut save = false;
    let flavor = state.flavor(settings);
    let home = settings.larp_home_dir();
    style::group(ui, |ui| {
        ui.label(egui::RichText::new("larp for this PC").strong());
        let busy = state.running();
        // The GPU and the build.
        let gpu = match (&state.gpu_name, state.scanned) {
            (Some(name), _) => name.clone(),
            (None, false) => "Detecting GPU…".to_string(),
            (None, true) => "No GPU found".to_string(),
        };
        small(ui, format!("GPU: {gpu}"), Tone::Muted);
        ui.horizontal(|ui| {
            ui.label("larp build");
            let current = match settings.larp_build {
                LarpBuild::Auto => format!("Automatic ({})", flavor.label()),
                other => other.label().to_string(),
            };
            ui.add_enabled_ui(!busy, |ui| {
                egui::ComboBox::from_id_salt("larp-build")
                    .selected_text(current)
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
        // The install folder.
        ui.horizontal(|ui| {
            ui.label("Install folder");
            let color = style::muted(ui);
            ui.label(
                egui::RichText::new(settings::truncate_middle(&home.display().to_string(), 50))
                    .small()
                    .color(color),
            )
            .on_hover_text(home.display().to_string());
        });
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!busy, egui::Button::new("Browse folder…"))
                .clicked()
            {
                state.start_browse();
            }
            if ui.button("Open folder").clicked() {
                open_folder(&home);
            }
        });
        // Installed and latest.
        match &state.installed {
            Some(installed) => {
                small(
                    ui,
                    format!(
                        "Installed: {} ({} build)",
                        installed.tag,
                        installed.build.label()
                    ),
                    Tone::Normal,
                );
            }
            None => small(ui, "Installed: not installed", Tone::Muted),
        }
        match (&state.latest, &state.check_error) {
            (Some(latest), _) if latest.flavor == flavor => {
                ui.horizontal(|ui| {
                    small(
                        ui,
                        format!("Latest: {} · {}", latest.tag, latest.date()),
                        Tone::Normal,
                    );
                    if ui.link("release page").clicked() {
                        open_url(&latest.html_url);
                    }
                });
            }
            (_, Some(error)) => small(ui, error.clone(), Tone::Warn),
            _ => small(ui, "Latest: not checked yet", Tone::Muted),
        }
        if let Some(included) = &state.included {
            small(ui, included_text(included), Tone::Muted);
        }
        if let Some(other) = other_larp_exe(settings, state.installed_exe.as_deref()) {
            small(
                ui,
                format!(
                    "The launcher is set to use another larp.exe ({}), not the installed one.",
                    other.display()
                ),
                Tone::Warn,
            );
            if ui.button("Use the installed larp").clicked() {
                settings.larp_exe = None;
                save = true;
            }
        }
        // The one button, or the progress.
        ui.add_space(4.0);
        if let Some(run) = &state.run {
            let (done, total) = run.progress.counts();
            let stage = run.progress.stage();
            let mut bar = egui::ProgressBar::new(stage_fraction(stage, done, total).unwrap_or(0.0))
                .text(stage_text(stage, done, total));
            if stage_fraction(stage, done, total).is_none() {
                bar = bar.animate(true);
            }
            ui.add(bar);
            let can_cancel = matches!(
                stage,
                Stage::Checking | Stage::Downloading | Stage::Unpacking
            );
            if ui
                .add_enabled(can_cancel, egui::Button::new("Cancel"))
                .clicked()
            {
                state.cancel();
            }
        } else {
            let action = state.action(settings);
            let (label, enabled) = primary_label(action, state.latest.as_ref(), flavor);
            let enabled = enabled && !state.checking();
            let button = egui::Button::new(egui::RichText::new(label).strong().size(15.0))
                .min_size(egui::vec2(ui.available_width(), 30.0));
            if ui.add_enabled(enabled, button).clicked() {
                if action.is_none() {
                    state.start_check(settings);
                } else {
                    state.start_run(settings);
                }
            }
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!state.checking(), egui::Button::new("Check now"))
                    .clicked()
                {
                    state.start_check(settings);
                }
                if state.checking() {
                    ui.add(egui::Spinner::new().size(14.0));
                    small(ui, "Checking…", Tone::Muted);
                }
            });
        }
        match &state.result {
            Some(Ok(line)) => small(ui, line.clone(), Tone::Good),
            Some(Err(error)) => small(ui, format!("Failed: {error}"), Tone::Bad),
            None => {}
        }
    });
    save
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
/// up to date; 1 for a failure. `releases_json` is the releases list (`None`:
/// ask GitHub); `images` the running larp.exe processes.
pub fn run_headless(
    settings: &Settings,
    vendor: Option<GpuVendor>,
    env: &HeadlessEnv,
    releases_json: Option<String>,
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
        settings.larp_home_dir().display()
    ));
    let request = SetupRequest {
        home: settings.larp_home_dir(),
        flavor,
        downloads: env.downloads.clone(),
    };
    let progress = Progress::default();
    let result = release::run_setup(&request, releases_json, images, &progress, &mut |line| {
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
        // A failed check shows its text and is not remembered.
        let (tx, rx) = channel();
        tx.send(Err(ReleaseError::RateLimited(
            "try again in about 5 min".into(),
        )))
        .expect("sent");
        state.checking = Some(rx);
        assert!(!state.tick(&mut settings, 1_800_000_500));
        assert_eq!(settings.larp_last_check, Some(1_800_000_000));
        assert!(
            state
                .check_error
                .as_deref()
                .is_some_and(|e| e.contains("limiting requests"))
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
        let mut settings = Settings {
            larp_home: Some(dir.path().join("larp")),
            ..Default::default()
        };
        let mut state = InstallState {
            vendor: Some(GpuVendor::Amd),
            gpu_name: Some("AMD Radeon RX 9070 XT".into()),
            scanned: true,
            ..Default::default()
        };
        state.tick(&mut settings, 0);
        // Not installed, nothing checked.
        let text = drawn(&mut state, &mut settings);
        assert!(text.lines().any(|l| l == "larp for this PC"), "{text}");
        assert!(text.contains("GPU: AMD Radeon RX 9070 XT"), "{text}");
        assert!(text.contains("Automatic (AMD)"), "{text}");
        assert!(text.contains("Installed: not installed"), "{text}");
        assert!(text.contains("Latest: not checked yet"), "{text}");
        assert!(text.lines().any(|l| l == "Find the latest larp"), "{text}");
        assert!(
            text.contains("Browse folder…") && text.contains("Open folder"),
            "{text}"
        );
        // After a check: the install button with the size.
        state.latest = Some(info("v1.1.2-amd", Flavor::Amd, 121_000_000));
        let text = drawn(&mut state, &mut settings);
        assert!(text.contains("Latest: v1.1.2-amd · 2026-12-05"), "{text}");
        assert!(text.contains("release page"), "{text}");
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
        assert!(text.contains("Installed: v1.1.2-amd (AMD build)"), "{text}");
        assert!(
            text.contains(
                "Included: FSR upscaling + frame generation, DLSS upscaling + frame generation"
            ),
            "{text}"
        );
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
        // An Intel card: automatic means the standard build. Exit 0.
        let code = run_headless(
            &settings,
            Some(GpuVendor::Other),
            &env,
            Some(json.clone()),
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
                Some(json.clone()),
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
            run_headless(&other_home, None, &env, Some(json.clone()), &move || {
                running.clone()
            }),
            1
        );
        assert!(
            std::fs::read_to_string(&env.log_path)
                .expect("log")
                .contains("failed: larp is running")
        );
        // A releases answer that is not JSON: exit 1.
        assert_eq!(
            run_headless(&settings, None, &env, Some("nope".into()), &Vec::new),
            1
        );
        assert!(
            std::fs::read_to_string(&env.log_path)
                .expect("log")
                .contains("failed: unexpected answer")
        );
    }
}
