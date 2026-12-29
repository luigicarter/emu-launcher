//! VODKA's page: what it is, install and update (verified against the
//! release's SHA-256), its runtimes, the shared game folder, the saves note,
//! VODKA's own settings app, and a pinned bottom bar with the status line and
//! LAUNCH. The backend is [`crate::vodka_release`] and
//! [`crate::launch::vodka`]; this file only draws, keeps the background work
//! (the check, the install, the runtimes download, the launch) and decides
//! what LAUNCH may do. The layout follows [`crate::larp_page`]'s Launch tab.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use eframe::egui;

use crate::emulators::{self, Availability, Emulator};
use crate::gpu::AdapterInfo;
use crate::larp_install::{stage_fraction, stage_text};
use crate::larp_page::{game_status, spawn_dialog, status_text};
use crate::larp_release::{Progress, ReleaseError, Stage};
use crate::launch::{self, LaunchSpec};
use crate::saves;
use crate::settings::larp_ini::{
    IniSession, any_other_runner_running, running_larp_images, running_port_images,
    running_vodka_images, vodka_running_in,
};
use crate::settings::larp_settings_tab::{self, TabState};
use crate::settings::larp_ui::{self, PathAction, PortSubTab, StandaloneImportState};
use crate::settings::{self, GpuVendor, Settings};
use crate::style::{self, ButtonKind, Tone};
use crate::vodka_8gb;
use crate::vodka_release::{
    self as vodka, RuntimesOutcome, VodkaAction, VodkaInstalled, VodkaRelease, VodkaReport,
};

/// What the About card says.
pub const ABOUT: &str = "Vodka Continued is maintained by ClemEsBot1 and builds on skuza's VODKA. It uses the same game folder and shared saves. You can keep launching the original until you choose to switch.";

pub use crate::vodka_release::REPO_URL;

fn edition_name(home: &Path) -> &'static str {
    if home.join(vodka::CONTINUED_EXE).is_file() {
        "Vodka Continued"
    } else {
        "VODKA"
    }
}

fn amd_note(home: &Path) -> &'static str {
    if home.join(vodka::CONTINUED_EXE).is_file() {
        "Vodka Continued supports FSR on Radeon. Use its settings app to configure the renderer."
    } else {
        "AMD Radeon (RDNA 2+) support is experimental in v0.7.0+ of the original VODKA."
    }
}

/// How old the last check may be before the page looks again by itself (the
/// first look of a session is made whatever it says).
const RECHECK_AFTER: u64 = 6 * 3600;

/// How the launch is started (a test replaces it so no process runs): the
/// page, the command, and whether the launcher closes once it is up.
type Spawner = fn(&mut VodkaPage, &LaunchSpec, bool) -> Result<(), String>;

/// How the runtimes download is started (a test replaces it).
type RuntimesStarter = fn(&Path) -> Receiver<RuntimesOutcome>;

/// An install or update running on a thread.
struct InstallRun {
    progress: Arc<Progress>,
    /// The tag that was installed, or a calm error.
    rx: Receiver<Result<String, String>>,
}

/// The runtimes script running on a thread.
struct RuntimesRun {
    rx: Receiver<RuntimesOutcome>,
    began: Instant,
}

/// What the launcher keeps for VODKA: the check, the install, the runtimes
/// download, the running launch and its log.
pub struct VodkaPage {
    pub sub: PortSubTab,
    runner: launch::Runner,
    /// A close-on-launch launch inside its survival window (see
    /// [`crate::larp_page`]).
    launching: Option<launch::Launched>,
    /// The log as rendered: everything taken from the runner, newest last.
    log_view: Vec<String>,
    autoscroll: bool,
    /// Why the last LAUNCH did not start anything.
    launch_error: Option<String>,
    /// A launch held back because the saves could not be backed up before
    /// switching runner: why. "Launch anyway" goes on without the backup.
    backup_blocked: Option<String>,
    /// The game folder/exe dialog on its own thread (`true`: the folder).
    browse: Option<(bool, Receiver<Option<PathBuf>>)>,
    /// The "Install from zip" dialog on its own thread.
    pick_zip: Option<Receiver<Option<PathBuf>>>,
    /// The home as last read, and when.
    home_seen: Option<PathBuf>,
    last_read: Option<Instant>,
    /// What the home's marker says is installed.
    installed: Option<VodkaInstalled>,
    /// The newest release, once a check has found it.
    latest: Option<VodkaRelease>,
    check: Option<Receiver<Result<VodkaRelease, ReleaseError>>>,
    /// The check in flight was asked for by the user.
    check_manual: bool,
    check_error: Option<String>,
    /// An automatic check failed: no more of them this session (the button
    /// still checks).
    auto_failed: bool,
    run: Option<InstallRun>,
    /// The last install's result line (good) or calm error.
    result: Option<Result<String, String>>,
    runtimes: Option<RuntimesRun>,
    runtimes_outcome: Option<RuntimesOutcome>,
    /// An install finished and the runtimes are not there: the download
    /// starts by itself.
    runtimes_pending: bool,
    runtimes_starter: RuntimesStarter,
    /// `vodka.exe` of the home, or larp, runs (looked at once a second while
    /// the page shows).
    vodka_running: bool,
    larp_running: bool,
    other_running: bool,
    running_checked: Option<Instant>,
    shown_at: Option<Instant>,
    /// Why VODKA's own settings app did not start.
    settings_note: Option<String>,
    ini: IniSession,
    ini_tab: TabState,
    saves_ui: StandaloneImportState,
    spawner: Spawner,
}

impl Default for VodkaPage {
    fn default() -> Self {
        VodkaPage::new()
    }
}

/// Writes the settings back; a failed write is not fatal, the run goes on with
/// what is in memory. (The unit tests never write the user's settings.toml.)
fn persist(settings: &Settings) {
    if cfg!(test) {
        return;
    }
    if let Err(err) = settings.save() {
        eprintln!("emu launcher: saving the settings failed: {err:#}");
    }
}

/// Opens a folder in Explorer (made first when it is not there yet).
pub(crate) fn open_folder(path: &Path) {
    let _ = std::fs::create_dir_all(path);
    let _ = std::process::Command::new("explorer").arg(path).spawn();
}

/// Opens a file in the program Windows has for it.
pub(crate) fn open_file(path: &Path) {
    let _ = std::process::Command::new("explorer").arg(path).spawn();
}

/// Opens a web address in the default browser.
pub(crate) fn open_url(url: &str) {
    if url.starts_with("https://") {
        let _ = std::process::Command::new("explorer").arg(url).spawn();
    }
}

/// A link-looking text that reports a click.
pub(crate) fn link(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Label::new(
            egui::RichText::new(text)
                .size(style::size::BODY)
                .color(style::ACCENT)
                .underline(),
        )
        .sense(egui::Sense::click()),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A button that is greyed out, with `reason` on hover, while `reason` is
/// given. Returns whether it was clicked.
pub(crate) fn gated_button(
    ui: &mut egui::Ui,
    kind: ButtonKind,
    text: &str,
    compact: bool,
    reason: Option<&str>,
) -> bool {
    ui.add_enabled_ui(reason.is_none(), |ui| {
        let button = style::button(ui, kind, text, egui::vec2(0.0, 0.0), compact, None);
        match reason {
            Some(reason) => button.on_disabled_hover_text(reason),
            None => button,
        }
    })
    .inner
    .clicked()
}

/// The Install card's accent button; `reason` greys it out. Returns whether
/// it was clicked.
pub(crate) fn primary_install_button(
    ui: &mut egui::Ui,
    label: &str,
    reason: Option<&str>,
) -> bool {
    ui.add_enabled_ui(reason.is_none(), |ui| {
        let button = style::button(
            ui,
            ButtonKind::Primary,
            label,
            egui::vec2(180.0, 38.0),
            false,
            Some(style::glyph::DOWNLOAD),
        );
        match reason {
            Some(reason) => button.on_disabled_hover_text(reason),
            None => button,
        }
    })
    .inner
    .clicked()
}

/// The line and tone for how a runtimes download ended.
pub fn runtimes_note(outcome: &RuntimesOutcome) -> (Tone, String) {
    if outcome.ok() {
        return (Tone::Good, "Runtimes downloaded and verified.".to_string());
    }
    match (&outcome.error, outcome.exit_code) {
        (Some(why), _) => (
            Tone::Bad,
            format!("The runtimes download could not run: {why}"),
        ),
        (None, Some(code)) => (
            Tone::Bad,
            format!("The runtimes download failed (exit code {code}); the log says why."),
        ),
        (None, None) => (
            Tone::Bad,
            "The runtimes download ended without a result; the log may say why.".to_string(),
        ),
    }
}

/// What a launch has settled before the process starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    /// Identity of the edition and version used for save backups.
    pub identity: String,
    /// The backup of the shared saves made for this launch, when one was
    /// (the runner is not the one that launched last).
    pub backup: Option<PathBuf>,
}

/// The saves step of a launch: the runner's identity ([`vodka::identity`]) and,
/// unless `skip_backup` ("Launch anyway"), the backup a switch of runner
/// needs ([`saves::prepare_launch_in`]; a failed one is the `Err` that holds
/// the launch back). The folders are given so a test uses its own.
pub fn prepare(
    settings: &Settings,
    skip_backup: bool,
    saves_dir: Option<&Path>,
    backups: &Path,
    stamp: &str,
) -> Result<Prepared, String> {
    let identity = vodka::identity(&settings.vodka_home_dir());
    let mut backup = None;
    if !skip_backup
        && let saves::Prep::BackedUp(zip) =
            saves::prepare_launch_in(settings, &identity, saves_dir, backups, stamp)?
    {
        backup = zip;
    }
    Ok(Prepared { identity, backup })
}

/// The default way to start the launch: attached to the launcher
/// ([`launch::Runner`]), or, when the launcher closes once the game is up,
/// inside the survival window ([`launch::spawn_logged`]).
fn spawn_real(
    page: &mut VodkaPage,
    spec: &LaunchSpec,
    close_on_launch: bool,
) -> Result<(), String> {
    let logs = settings::logs_dir("vodka");
    if close_on_launch {
        let launched = launch::spawn_logged(spec, &logs).map_err(|err| format!("{err:#}"))?;
        page.log_view.clear();
        page.launching = Some(launched);
        Ok(())
    } else {
        page.runner
            .start_in(spec, &logs)
            .map_err(|err| format!("{err:#}"))
    }
}

impl VodkaPage {
    pub fn new() -> VodkaPage {
        VodkaPage {
            sub: PortSubTab::Launch,
            runner: launch::Runner::new(),
            launching: None,
            log_view: Vec::new(),
            autoscroll: true,
            launch_error: None,
            backup_blocked: None,
            browse: None,
            pick_zip: None,
            home_seen: None,
            last_read: None,
            installed: None,
            latest: None,
            check: None,
            check_manual: false,
            check_error: None,
            auto_failed: false,
            run: None,
            result: None,
            runtimes: None,
            runtimes_outcome: None,
            runtimes_pending: false,
            runtimes_starter: vodka::run_runtimes,
            vodka_running: false,
            larp_running: false,
            other_running: false,
            running_checked: None,
            shown_at: None,
            settings_note: None,
            ini: IniSession::new(),
            ini_tab: TabState::default(),
            saves_ui: StandaloneImportState::default(),
            spawner: spawn_real,
        }
    }

    /// Closing the window while VODKA is being installed stops the install
    /// (nothing is replaced until the download and its checks are through).
    pub fn on_exit(&mut self) {
        self.cancel_install();
    }

    /// A launch is running, or starting (the update pop-up waits for it).
    pub fn launch_active(&mut self) -> bool {
        self.runner.is_running() || self.launching.is_some()
    }

    /// An install or a runtimes download is running (the home is being
    /// written).
    pub fn busy(&self) -> bool {
        self.run.is_some() || self.runtimes.is_some()
    }

    fn cancel_install(&mut self) {
        if let Some(run) = &self.run {
            run.progress.cancel();
        }
    }

    // -- background work ---------------------------------------------------

    /// Once a frame, whichever tab shows: advances the launch, reads the home,
    /// collects the check, the install, the runtimes download and a finished
    /// dialog. Returns whether the settings have to be saved.
    pub fn tick(&mut self, ctx: &egui::Context, settings: &mut Settings) -> bool {
        let mut save = false;
        self.runner_poll(ctx);
        self.launch_poll(ctx);
        let home = settings.vodka_home_dir();
        self.read_home(&home);
        self.poll_running(&home);
        save |= self.poll_check(ctx, settings);
        self.poll_pick_zip(ctx, &home);
        save |= self.poll_install(ctx, &home);
        if self.runtimes_pending && self.run.is_none() && self.runtimes.is_none() {
            self.runtimes_pending = false;
            if !vodka::runtimes_ready(&home) {
                self.start_runtimes(&home);
            }
        }
        self.poll_runtimes(ctx);
        save |= self.browse_poll(settings);
        save
    }

    /// Notices a launch's exit and takes the new log lines.
    fn runner_poll(&mut self, ctx: &egui::Context) {
        let running = self.runner.is_running();
        self.log_view.extend(self.runner.take_new_lines());
        if self.log_view.len() > 2000 {
            let drop = self.log_view.len() - 2000;
            self.log_view.drain(..drop);
        }
        if running {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    /// Follows a close-on-launch launch through its survival window: ended
    /// inside it, the window stays open and says why; still running after it,
    /// the child is let go of (never killed) and the window closes.
    fn launch_poll(&mut self, ctx: &egui::Context) {
        let Some(launched) = self.launching.as_mut() else {
            return;
        };
        match launched.outcome(launch::SURVIVAL_WINDOW) {
            launch::LaunchOutcome::Pending => {
                ctx.request_repaint_after(Duration::from_millis(250));
            }
            launch::LaunchOutcome::Exited { message, .. } => {
                self.log_view = launch::read_log_tail(launched.log(), 200);
                self.launch_error = Some(message);
                self.launching = None;
            }
            launch::LaunchOutcome::Survived => {
                self.launching = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    /// Reads the home's marker: when the home changed, and at most once a
    /// second otherwise (not while an install writes it).
    fn read_home(&mut self, home: &Path) {
        let stale = self
            .last_read
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(1));
        if self.home_seen.as_deref() != Some(home) || (stale && self.run.is_none()) {
            self.installed = vodka::active_install(home);
            self.home_seen = Some(home.to_path_buf());
            self.last_read = Some(Instant::now());
        }
    }

    /// Whether VODKA and larp run, once a second while the page is showing
    /// (never in the unit tests, which set the flags themselves).
    fn poll_running(&mut self, home: &Path) {
        let showing = self
            .shown_at
            .is_some_and(|at| at.elapsed() < Duration::from_secs(3));
        if cfg!(test) || !showing {
            return;
        }
        if self
            .running_checked
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(1))
        {
            self.running_checked = Some(Instant::now());
            let all = running_port_images();
            self.vodka_running = vodka_running_in(home, &all);
            self.larp_running = !running_larp_images().is_empty();
            self.other_running =
                !self.larp_running && any_other_runner_running(home, vodka::PROGRAMS, &all);
        }
    }

    /// Checks for the newest stable Vodka Continued release, on a thread.
    /// `manual`: the user asked, so a failure is told (an automatic one is
    /// not repeated this session either way).
    fn start_check(&mut self, manual: bool) {
        self.start_check_with(manual, vodka::check_latest);
    }

    /// [`Self::start_check`] with the lookup given (a test gives its own).
    fn start_check_with(
        &mut self,
        manual: bool,
        fetch: impl FnOnce() -> Result<VodkaRelease, ReleaseError> + Send + 'static,
    ) {
        if self.check.is_some() || self.run.is_some() {
            return;
        }
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(fetch());
        });
        self.check = Some(rx);
        self.check_manual = manual;
        if manual {
            self.auto_failed = false;
        }
    }

    /// Whether the page should look for a newer release by itself now: nothing
    /// is checking or installing, no automatic check failed this session, and
    /// either none was made yet or the last one is over six hours old.
    pub fn wants_check(&self, last_check: Option<u64>, now: u64) -> bool {
        self.check.is_none()
            && self.run.is_none()
            && !self.auto_failed
            && (self.latest.is_none()
                || last_check.is_none_or(|at| now.saturating_sub(at) > RECHECK_AFTER))
    }

    fn poll_check(&mut self, ctx: &egui::Context, settings: &mut Settings) -> bool {
        let Some(rx) = &self.check else {
            return false;
        };
        match rx.try_recv() {
            Ok(Ok(latest)) => {
                self.latest = Some(latest);
                self.check_error = None;
                self.check = None;
                settings.vodka_last_check = Some(crate::larp_update::unix_now());
                true
            }
            Ok(Err(error)) => {
                self.check_error = Some(vodka::calm_error(&error));
                self.auto_failed = !self.check_manual;
                self.check = None;
                false
            }
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(200));
                false
            }
            Err(TryRecvError::Disconnected) => {
                self.check = None;
                false
            }
        }
    }

    /// Starts the install or update the page offers, on a thread. Returns
    /// false when there is nothing to start now.
    fn start_install(&mut self, settings: &Settings) -> bool {
        let Some(latest) = self.latest.clone() else {
            return false;
        };
        self.start_install_with(
            latest,
            settings.vodka_home_dir(),
            |release, home, progress| {
                vodka::install(release, home, &running_vodka_images(), progress)
            },
        )
    }

    /// [`Self::start_install`] with the release, the home and the work given
    /// (a test gives its own: an install from a local zip).
    fn start_install_with(
        &mut self,
        release: VodkaRelease,
        home: PathBuf,
        work: impl FnOnce(&VodkaRelease, &Path, &Progress) -> Result<VodkaReport, ReleaseError>
        + Send
        + 'static,
    ) -> bool {
        self.start_run(move |progress| match work(&release, &home, progress) {
            Ok(_) => Ok(release.tag),
            Err(error) => Err(vodka::calm_error(&error)),
        })
    }

    /// Runs an install on a thread: `work` gives the tag it installed or a
    /// calm error. Returns false when something else is under way.
    fn start_run(
        &mut self,
        work: impl FnOnce(&Progress) -> Result<String, String> + Send + 'static,
    ) -> bool {
        if self.busy() || self.check.is_some() {
            return false;
        }
        let progress = Arc::new(Progress::default());
        let (tx, rx) = channel();
        {
            let progress = progress.clone();
            std::thread::spawn(move || {
                let _ = tx.send(work(&progress));
            });
        }
        self.result = None;
        self.run = Some(InstallRun { progress, rx });
        true
    }

    /// Opens the dialog for a Windows ZIP the user downloaded.
    fn start_pick_zip(&mut self) {
        if self.pick_zip.is_some() {
            return;
        }
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new()
                .set_title("Pick the Vodka Continued or original VODKA Windows ZIP")
                .add_filter("VODKA package", &["zip"]);
            if let Some(profile) = std::env::var_os("USERPROFILE") {
                let downloads = PathBuf::from(profile).join("Downloads");
                if downloads.is_dir() {
                    dialog = dialog.set_directory(downloads);
                }
            }
            let _ = tx.send(dialog.pick_file());
        });
        self.pick_zip = Some(rx);
    }

    /// Collects that dialog and installs the zip that was picked.
    fn poll_pick_zip(&mut self, ctx: &egui::Context, home: &Path) {
        let Some(rx) = &self.pick_zip else {
            return;
        };
        match rx.try_recv() {
            Ok(Some(zip)) => {
                self.pick_zip = None;
                let home = home.to_path_buf();
                let started = self.start_run(move |progress| {
                    vodka::install_local(&zip, &home, &running_vodka_images(), progress)
                        .map_err(|error| vodka::calm_local_error(&error))
                });
                if !started {
                    self.result = Some(Err(
                        "Something else was under way, so nothing was installed; try again."
                            .to_string(),
                    ));
                }
                ctx.request_repaint();
            }
            Ok(None) | Err(TryRecvError::Disconnected) => self.pick_zip = None,
            Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
        }
    }

    /// Collects a finished install. A good one reads the home again and, when
    /// the runtimes are not there, starts their download by itself.
    fn poll_install(&mut self, ctx: &egui::Context, home: &Path) -> bool {
        let Some(run) = &self.run else {
            return false;
        };
        match run.rx.try_recv() {
            Ok(result) => {
                self.run = None;
                self.last_read = None;
                self.installed = vodka::active_install(home);
                self.result = Some(result.map(|tag| {
                    self.runtimes_pending = !vodka::runtimes_ready(home);
                    format!("{} is installed.", vodka::release_name(&tag))
                }));
                ctx.request_repaint();
            }
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            Err(TryRecvError::Disconnected) => {
                self.run = None;
                self.result = Some(Err("The install stopped unexpectedly.".to_string()));
            }
        }
        false
    }

    /// Starts the runtimes download (VODKA's own script, logged), unless one
    /// or an install is running.
    fn start_runtimes(&mut self, home: &Path) {
        if self.busy() {
            return;
        }
        self.runtimes_outcome = None;
        if !home.join("scripts").join("get-runtimes.ps1").is_file() {
            self.runtimes_outcome = Some(RuntimesOutcome {
                log: None,
                exit_code: None,
                error: Some("its script is missing: install VODKA again".to_string()),
            });
            return;
        }
        self.runtimes = Some(RuntimesRun {
            rx: (self.runtimes_starter)(home),
            began: Instant::now(),
        });
    }

    fn poll_runtimes(&mut self, ctx: &egui::Context) {
        let Some(run) = &self.runtimes else {
            return;
        };
        match run.rx.try_recv() {
            Ok(outcome) => {
                self.runtimes_outcome = Some(outcome);
                self.runtimes = None;
                ctx.request_repaint();
            }
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(200));
            }
            Err(TryRecvError::Disconnected) => {
                self.runtimes_outcome = Some(RuntimesOutcome {
                    log: None,
                    exit_code: None,
                    error: Some("the download stopped unexpectedly".to_string()),
                });
                self.runtimes = None;
            }
        }
    }

    /// Spawns the game folder or exe dialog (see [`spawn_dialog`]).
    fn start_browse(&mut self, folder: bool, settings: &Settings) {
        if self.browse.is_some() {
            return;
        }
        // The exe dialog starts in the game folder, where the exe lives.
        let start_dir = (!folder).then(|| settings.game_dir.clone()).flatten();
        self.browse = Some((folder, spawn_dialog(folder, start_dir)));
    }

    /// Collects the dialog, when done. The settings are the ones larp uses, so
    /// a pick here is a pick there. Returns whether they changed.
    fn browse_poll(&mut self, settings: &mut Settings) -> bool {
        let Some((folder, rx)) = &self.browse else {
            return false;
        };
        let folder = *folder;
        match rx.try_recv() {
            Ok(Some(picked)) => {
                if folder && picked.is_dir() {
                    settings.set_game_dir(picked);
                } else if !folder && picked.is_file() {
                    settings.game_exe = Some(picked);
                }
                self.browse = None;
                true
            }
            Ok(None) | Err(TryRecvError::Disconnected) => {
                self.browse = None;
                false
            }
            Err(TryRecvError::Empty) => false,
        }
    }

    /// What a click in the game path rows asks for. Returns whether the
    /// settings changed.
    fn path_action(&mut self, action: PathAction, settings: &mut Settings) -> bool {
        match action {
            PathAction::BrowseGameDir => self.start_browse(true, settings),
            PathAction::BrowseGameExe => self.start_browse(false, settings),
            PathAction::ClearGameExe => {
                settings.game_exe = None;
                return true;
            }
            // The page draws no larp.exe row.
            PathAction::BrowseLarpExe | PathAction::ClearLarpExe => {}
        }
        false
    }

    /// Starts VODKA's own settings app (graphics, controls and PC Setup),
    /// detached.
    fn open_settings_app(&mut self, home: &Path) {
        let spec = LaunchSpec {
            program: vodka::programs(home).1,
            args: Vec::new(),
            cwd: home.to_path_buf(),
            env: Vec::new(),
            env_remove: Vec::new(),
            log_header: Vec::new(),
        };
        self.settings_note = launch::start_detached(&spec)
            .err()
            .map(|err| format!("VODKA's settings could not be started: {err:#}"));
    }

    // -- LAUNCH --------------------------------------------------------------

    /// Why LAUNCH cannot start now (the first reason), or none: the card is not
    /// supported, VODKA is not installed (or is pre-`v0.7.0` on AMD), an install
    /// or a runtimes download is running, the runtimes are missing, no game is
    /// chosen, or VODKA or larp is running.
    pub fn launch_blocker(
        &self,
        settings: &Settings,
        available: &Availability,
        child_running: bool,
        vendor: Option<GpuVendor>,
    ) -> Option<String> {
        if let Err(why) = available {
            return Some(why.clone());
        }
        let home = settings.vodka_home_dir();
        if !vodka::programs(&home).0.is_file() {
            return Some(launch::vodka::NOT_INSTALLED.to_string());
        }
        if vendor == Some(GpuVendor::Amd)
            && let Some(installed) = &self.installed
            && !vodka::supports_amd_version(&installed.tag)
        {
            return Some(format!(
                "VODKA {} crashes on AMD cards: update to v0.7.0 or newer first.",
                installed.tag
            ));
        }
        if self.run.is_some() {
            return Some("VODKA is being installed".to_string());
        }
        if self.runtimes.is_some() {
            return Some("The runtimes are downloading".to_string());
        }
        if !vodka::runtimes_ready(&home) {
            return Some(launch::vodka::RUNTIMES_MISSING.to_string());
        }
        if settings.resolved_game_exe().is_none() {
            return Some("No game executable selected.".to_string());
        }
        if child_running || self.vodka_running {
            return Some("VODKA is already running".to_string());
        }
        if self.larp_running {
            return Some("larp is running: close the game first".to_string());
        }
        if self.other_running {
            return Some("Another game port is running: close the game first".to_string());
        }
        if self.launching.is_some() {
            return Some("A launch is starting".to_string());
        }
        None
    }

    /// Starts the launch: the saves are merged (once) and, when the runner is
    /// not the one that launched last, backed up first; a failed backup holds
    /// the launch back (`skip_backup` is "Launch anyway"). After a successful
    /// start the runner is remembered. Returns whether the settings changed.
    fn do_launch(&mut self, settings: &mut Settings, skip_backup: bool) -> bool {
        let mut save = false;
        self.launch_error = None;
        self.backup_blocked = None;
        let running = self.vodka_running || !running_larp_images().is_empty();
        save |= saves::ensure_merged(settings, running);
        let prepared = prepare(
            settings,
            skip_backup,
            settings::shared_saves_dir().as_deref(),
            &settings::backups_dir(),
            &saves::local_stamp(),
        );
        let identity = match prepared {
            Ok(prepared) => {
                if prepared.backup.is_some() {
                    settings.last_backup = Some(crate::larp_update::unix_now());
                    save = true;
                }
                prepared.identity
            }
            Err(why) => {
                self.backup_blocked = Some(why);
                return save;
            }
        };
        // What is launched is what the next start reopens with (close-on-launch
        // ends this window once it is up).
        persist(settings);
        let started = match launch::vodka::spec(settings) {
            Ok(spec) => {
                let spawn = self.spawner;
                match spawn(self, &spec, settings.close_on_launch) {
                    Ok(()) => true,
                    Err(why) => {
                        self.launch_error = Some(why);
                        false
                    }
                }
            }
            Err(err) => {
                self.launch_error = Some(format!("{err:#}"));
                false
            }
        };
        if started {
            settings.last_runner = Some(identity);
            persist(settings);
            save = true;
        }
        save
    }

    // -- drawing -----------------------------------------------------------

    /// Draws the page: the scrolling cards and, pinned at the bottom of the
    /// window, the status line and LAUNCH. `adapters` are the detected GPUs
    /// and `scanned` whether the scan is done. Returns whether the settings
    /// have to be saved.
    fn update_available(&self) -> bool {
        self.latest
            .as_ref()
            .is_some_and(|latest| matches!(vodka::decide(self.installed.as_ref(), latest), VodkaAction::Update))
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        settings: &mut Settings,
        adapters: &[AdapterInfo],
        scanned: bool,
    ) -> bool {
        let mut save = false;
        if self
            .shown_at
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(3))
        {
            // First frame of a visit: look at the processes at once.
            self.running_checked = None;
        }
        self.shown_at = Some(Instant::now());
        let available = emulators::availability(Emulator::Vodka, settings, adapters, !scanned);
        let vendor = emulators::effective_vendor(settings, adapters);
        if available.is_ok()
            && !cfg!(test)
            && self.wants_check(settings.vodka_last_check, crate::larp_update::unix_now())
        {
            self.start_check(false);
        }
        let update_available = self.update_available();
        let sub_tabs = PortSubTab::tabs(update_available);
        egui::Panel::top("vodka-sub-tabs")
            .frame(
                egui::Frame::new()
                    .fill(style::BG)
                    .inner_margin(egui::Margin {
                        left: style::WINDOW_MARGIN,
                        right: style::WINDOW_MARGIN,
                        top: 14,
                        bottom: 6,
                    }),
            )
            .show_separator_line(false)
            .show(ui, |ui| {
                style::segmented_nav(ui, "vodka-sub-nav", &mut self.sub, &sub_tabs, None);
            });
        let page_frame = || {
            egui::Frame::new()
                .fill(style::BG)
                .inner_margin(egui::Margin::symmetric(style::WINDOW_MARGIN, 8))
        };
        match self.sub {
            PortSubTab::Launch => {
                egui::Panel::bottom("vodka-launch-bar")
                    .frame(
                        egui::Frame::new()
                            .fill(style::BAR)
                            .inner_margin(egui::Margin::symmetric(style::WINDOW_MARGIN, 12)),
                    )
                    .show_separator_line(false)
                    .show(ui, |ui| {
                        save |= self.bottom_panel(ui, settings, &available, vendor, update_available);
                    });
                egui::CentralPanel::default()
                    .frame(page_frame())
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                save |= self.launch_content(
                                    ui,
                                    settings,
                                    adapters,
                                    scanned,
                                    &available,
                                    vendor,
                                    update_available,
                                );
                            });
                    });
            }
            PortSubTab::Setup => {
                egui::CentralPanel::default()
                    .frame(page_frame())
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                self.setup_content(ui, settings, &available, vendor);
                            });
                    });
            }
            PortSubTab::Settings => {
                let data_dir = settings.vodka_home_dir().join("data");
                let port_running = !cfg!(test) && (self.runner.is_running() || self.vodka_running);
                egui::CentralPanel::default()
                    .frame(page_frame())
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                larp_settings_tab::port_game_settings_tab(
                                    ui,
                                    &mut self.ini_tab,
                                    &mut self.ini,
                                    settings.resolved_game_exe().as_deref(),
                                    &data_dir,
                                    "VODKA",
                                    port_running,
                                    false,
                                );
                            });
                    });
            }
        }
        save
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_content(
        &mut self,
        ui: &mut egui::Ui,
        settings: &mut Settings,
        adapters: &[AdapterInfo],
        scanned: bool,
        available: &Availability,
        vendor: Option<GpuVendor>,
        update_available: bool,
    ) -> bool {
        let mut save = false;
        let home = settings.vodka_home_dir();
        let exe_there = vodka::programs(&home).0.is_file();
        let runtimes_ready = vodka::runtimes_ready(&home);
        let amd_pre_070 = vendor == Some(GpuVendor::Amd)
            && self
                .installed
                .as_ref()
                .is_some_and(|inst| !vodka::supports_amd_version(&inst.tag));
        let port_data = home.join("data");
        let port_running = !cfg!(test) && (self.runner.is_running() || self.vodka_running);
        let nvidia = larp_ui::effective_nvidia(adapters, scanned);

        // Hero status card matching larp's layout.
        style::card_untitled(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.horizontal(|ui| {
                ui.add(
                    egui::Label::new(style::hero_title(ui, edition_name(&home))).selectable(false),
                );
                if let Some(installed) = &self.installed {
                    style::chip(ui, vodka::version(&installed.tag), Tone::Muted);
                }
            });
            let (tone, text, open_setup) = if let Err(why) = available {
                (Tone::Warn, why.clone(), false)
            } else if !exe_there {
                (
                    Tone::Warn,
                    "Not installed — open Setup to install.".to_string(),
                    true,
                )
            } else if !runtimes_ready {
                (
                    Tone::Warn,
                    "Runtimes missing — open Setup to download them.".to_string(),
                    true,
                )
            } else if amd_pre_070 {
                let tag = self
                    .installed
                    .as_ref()
                    .map(|i| i.tag.as_str())
                    .unwrap_or("this version");
                (
                    Tone::Warn,
                    format!("VODKA {tag} crashes on AMD cards — open Setup to update to v0.7.0+."),
                    true,
                )
            } else if update_available {
                let latest = self
                    .latest
                    .as_ref()
                    .map(|r| vodka::release_name(&r.tag))
                    .unwrap_or_default();
                (
                    Tone::Accent,
                    format!("Ready · update to {latest} available"),
                    true,
                )
            } else {
                (Tone::Good, "Ready".to_string(), false)
            };
            ui.horizontal(|ui| {
                style::status_row(ui, tone, &text, None);
                if open_setup && style::small_button(ui, "Open Setup").clicked() {
                    self.sub = PortSubTab::Setup;
                }
            });
            if available.is_ok() && vendor == Some(GpuVendor::Amd) {
                style::note(ui, amd_note(&home), Tone::Muted);
            }
        });

        let issues = settings.validate(adapters);
        style::card(ui, "Game", |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            if let Some(action) = larp_ui::game_path_rows(ui, settings, false) {
                save |= self.path_action(action, settings);
            }
            style::divider(ui);
            game_status(ui, settings, &issues);
            style::divider(ui);
            let shared = settings::shared_saves_dir();
            let running_any = !cfg!(test)
                && (self.runner.is_running()
                    || self.vodka_running
                    || self.larp_running
                    || self.other_running);
            save |= larp_ui::port_saves_controls(
                ui,
                &mut self.saves_ui,
                settings,
                &port_data,
                shared.as_deref(),
                &settings::backups_dir(),
                running_any,
            );
        });

        let gfx_heading = larp_ui::graphics_card_title(settings, if scanned { adapters } else { &[] });
        style::card(ui, &gfx_heading, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            save |= larp_ui::port_graphics_options(
                ui,
                settings,
                &mut self.ini,
                "vodka",
                "VODKA",
                &port_data,
                port_running,
                vendor,
                nvidia,
                larp_ui::Part::Graphics,
            );
        });

        style::card(ui, "Memory", |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            // The Graphics card above has just looked at settings.ini.
            let card = scanned
                .then(|| settings::active_adapter(settings, adapters))
                .flatten();
            save |= vodka_8gb::row(ui, settings, &mut self.ini, card, port_running);
            style::divider(ui);
            save |= larp_ui::port_graphics_options(
                ui,
                settings,
                &mut self.ini,
                "vodka",
                "VODKA",
                &port_data,
                port_running,
                vendor,
                nvidia,
                larp_ui::Part::Memory,
            );
        });

        let meta = format!("{} lines", self.log_view.len());
        style::collapsing_card(
            ui,
            "vodka-log",
            "Log",
            Some((meta.as_str(), style::MUTED)),
            false,
            None,
            |ui| {
                ui.checkbox(&mut self.autoscroll, "autoscroll");
                egui::ScrollArea::vertical()
                    .id_salt("vodka-log-lines")
                    .max_height(220.0)
                    .auto_shrink([false, true])
                    .stick_to_bottom(self.autoscroll)
                    .show(ui, |ui| {
                        let skip = self.log_view.len().saturating_sub(200);
                        for line in &self.log_view[skip..] {
                            let lower = line.to_lowercase();
                            let color = if lower.contains("error") || lower.contains("failed") {
                                style::WARN
                            } else {
                                style::TEXT
                            };
                            ui.add(egui::Label::new(style::mono(line, color)).wrap());
                        }
                        if self.log_view.is_empty() {
                            style::note(ui, "Nothing launched yet.", Tone::Muted);
                        }
                    });
            },
        );
        save
    }

    fn setup_content(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Settings,
        available: &Availability,
        vendor: Option<GpuVendor>,
    ) {
        let home = settings.vodka_home_dir();
        let exe_there = vodka::programs(&home).0.is_file();

        style::card_untitled(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.horizontal(|ui| {
                ui.add(
                    egui::Label::new(style::hero_title(ui, edition_name(&home))).selectable(false),
                );
                if let Some(installed) = &self.installed {
                    style::chip(ui, vodka::version(&installed.tag), Tone::Muted);
                }
            });
            ui.add(
                egui::Label::new(
                    egui::RichText::new(ABOUT)
                        .size(style::size::BODY)
                        .color(style::TEXT),
                )
                .wrap(),
            );
            if link(ui, "git.gtahub.st/ClemEsBot1/vodka-continued").clicked() {
                open_url(REPO_URL);
            }
            if let Err(why) = available {
                style::banner(ui, Tone::Warn, why, None);
            } else if vendor == Some(GpuVendor::Amd) {
                style::note(ui, amd_note(&home), Tone::Muted);
            }
        });

        style::card(ui, "Install", |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            self.install_card(ui, settings, &home, exe_there);
        });

        style::card(ui, "Runtimes", |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            self.runtimes_card(ui, &home, exe_there);
        });

        style::card(ui, "VODKA settings", |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            style::note(
                ui,
                "VODKA's own app: graphics, controls and PC Setup.",
                Tone::Muted,
            );
            let reason = if self.busy() {
                Some("Wait until setup finishes")
            } else if !vodka::programs(&home).1.is_file() {
                Some("Install the settings app first")
            } else {
                None
            };
            if gated_button(
                ui,
                ButtonKind::Secondary,
                "Open VODKA's settings",
                false,
                reason,
            ) {
                self.open_settings_app(&home);
            }
            if let Some(note) = &self.settings_note {
                style::note(ui, note.clone(), Tone::Bad);
            }
        });
    }

    /// The Install card: what is installed, the newest release, the one
    /// button (or the progress), the result and the folder.
    fn install_card(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Settings,
        home: &Path,
        exe_there: bool,
    ) {
        let checking = self.check.is_some();
        let installing = self.run.is_some();
        let original =
            home.join(vodka::EXE_NAME).is_file() && !home.join(vodka::CONTINUED_EXE).is_file();
        let (installed_text, installed_tone) = match &self.installed {
            Some(installed) => (vodka::version(&installed.tag).to_string(), Tone::Normal),
            None if exe_there => (
                "VODKA is there, its version is not known".to_string(),
                Tone::Muted,
            ),
            None => ("Not installed".to_string(), Tone::Muted),
        };
        style::row(ui, "Installed", |ui| {
            let width = ui.available_width();
            ui.allocate_ui_with_layout(
                egui::vec2(width, style::ROW_HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    style::path_text(
                        ui,
                        &installed_text,
                        &installed_text,
                        match installed_tone {
                            Tone::Normal => style::TEXT,
                            other => other.palette(),
                        },
                    );
                },
            );
        });
        // The newest release and the "Check for updates" button.
        style::row(ui, "Latest", |ui| {
            let width = ui.available_width();
            ui.allocate_ui_with_layout(
                egui::vec2(width, style::ROW_HEIGHT),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    let reason = if checking {
                        Some("Checking now")
                    } else if installing {
                        Some("Wait until the install has finished")
                    } else {
                        None
                    };
                    if gated_button(ui, ButtonKind::Secondary, "Check for updates", true, reason) {
                        self.start_check(true);
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        if checking {
                            ui.add(egui::Spinner::new().size(14.0));
                            style::note(ui, "Checking…", Tone::Muted);
                        } else if let Some(latest) = &self.latest {
                            ui.label(style::semibold(
                                ui,
                                vodka::version(&latest.tag),
                                style::size::BODY,
                            ));
                            let date = latest.published.split('T').next().unwrap_or("");
                            let detail = if date.is_empty() {
                                format!("from {}", vodka::SOURCE_LABEL)
                            } else {
                                format!("{date} · from {}", vodka::SOURCE_LABEL)
                            };
                            style::note(ui, detail, Tone::Muted);
                        } else {
                            style::note(ui, "not checked yet", Tone::Muted);
                        }
                    });
                },
            );
        });
        if let Some(error) = &self.check_error {
            style::note(ui, error.clone(), Tone::Warn);
        }
        style::divider(ui);

        // The one button, or the progress.
        if let Some(run) = &self.run {
            let (done, total) = run.progress.counts();
            let stage = run.progress.stage();
            let fraction = stage_fraction(stage, done, total);
            let mut bar = egui::ProgressBar::new(fraction.unwrap_or(0.0))
                .text(stage_text(stage, done, total))
                .fill(style::ACCENT)
                .corner_radius(egui::CornerRadius::same(style::WIDGET_RADIUS))
                .desired_height(22.0);
            if fraction.is_none() {
                bar = bar.animate(true);
            }
            ui.add(bar);
            let can_cancel = matches!(
                stage,
                Stage::Idle | Stage::Checking | Stage::Downloading | Stage::Unpacking
            );
            let reason = (!can_cancel).then_some("It is nearly done");
            if gated_button(ui, ButtonKind::Secondary, "Cancel", false, reason) {
                self.cancel_install();
            }
        } else {
            if original {
                style::note(
                    ui,
                    "Switching installs Vodka Continued in this folder. Back up your VODKA folder, settings and saves first.",
                    Tone::Warn,
                );
            }
            let action = self
                .latest
                .as_ref()
                .map(|latest| vodka::decide(self.installed.as_ref(), latest));
            match action {
                Some(VodkaAction::UpToDate) => {
                    ui.horizontal(|ui| {
                        style::chip_with(ui, Some(style::glyph::CHECK), "Up to date", Tone::Good);
                    });
                }
                Some(action) => {
                    let tag = self
                        .latest
                        .as_ref()
                        .map(|latest| latest.tag.clone())
                        .unwrap_or_default();
                    let label = if original && vodka::is_continued(&tag) {
                        format!("Switch to {}", vodka::release_name(&tag))
                    } else if action == VodkaAction::Install {
                        format!("Install {}", vodka::release_name(&tag))
                    } else {
                        format!("Update to {}", vodka::version(&tag))
                    };
                    let reason = if checking {
                        Some("Checking for the newest release")
                    } else if self.runtimes.is_some() {
                        Some("Wait until the runtimes download has finished")
                    } else if self.vodka_running {
                        Some("Close VODKA first")
                    } else {
                        None
                    };
                    if primary_install_button(ui, &label, reason) {
                        self.start_install(settings);
                    }
                }
                None if self.installed.is_none() => {
                    // The newest release is not known yet (or could not be
                    // read): the button waits for it.
                    let reason = if checking {
                        "Checking for the newest release"
                    } else {
                        "The newest release is not known: use Check for updates"
                    };
                    primary_install_button(ui, "Install Vodka Continued", Some(reason));
                }
                None => {}
            }
            // By hand: the site in the browser, then the zip from there.
            let reason = if checking {
                Some("Checking for the newest release")
            } else if self.pick_zip.is_some() {
                Some("Pick the zip in the open dialog")
            } else if self.runtimes.is_some() {
                Some("Wait until the runtimes download has finished")
            } else if self.vodka_running {
                Some("Close VODKA first")
            } else {
                None
            };
            ui.horizontal(|ui| {
                if style::small_button(ui, "Open download page").clicked() {
                    open_url(&format!("{REPO_URL}/releases"));
                }
                if gated_button(ui, ButtonKind::Secondary, "Install from zip…", true, reason) {
                    self.start_pick_zip();
                }
            });
            style::note(
                ui,
                "Save vodka-continued-win64.zip and SHA256SUMS.txt from the same release in one folder, then select the ZIP.",
                Tone::Muted,
            );
        }
        match &self.result {
            Some(Ok(line)) => style::status_row(ui, Tone::Good, line, None),
            Some(Err(line)) => style::status_row(ui, Tone::Bad, line, None),
            None => {}
        }
        style::divider(ui);
        style::row(ui, "Folder", |ui| {
            let width = ui.available_width();
            ui.allocate_ui_with_layout(
                egui::vec2(width, style::ROW_HEIGHT),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    if style::small_button(ui, "Open folder").clicked() {
                        open_folder(home);
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let shown = settings::truncate_middle(&home.display().to_string(), 56);
                        style::path_text(ui, &shown, &home.display().to_string(), style::TEXT);
                    });
                },
            );
        });
    }

    /// The Runtimes card: ready or missing, the download button, its progress
    /// and how the last one ended.
    fn runtimes_card(&mut self, ui: &mut egui::Ui, home: &Path, exe_there: bool) {
        let ready = vodka::runtimes_ready(home);
        style::row(ui, "Runtimes", |ui| {
            let width = ui.available_width();
            ui.allocate_ui_with_layout(
                egui::vec2(width, style::ROW_HEIGHT),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    let reason = if !exe_there {
                        Some("VODKA is not installed: install it first")
                    } else if self.run.is_some() {
                        Some("Wait until the install has finished")
                    } else if self.runtimes.is_some() {
                        Some("Downloading now")
                    } else if self.vodka_running {
                        Some("Close VODKA first")
                    } else {
                        None
                    };
                    if gated_button(ui, ButtonKind::Secondary, "Download runtimes", true, reason) {
                        self.start_runtimes(home);
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        if let Some(run) = &self.runtimes {
                            ui.add(egui::Spinner::new().size(14.0));
                            style::note(
                                ui,
                                format!("Downloading runtimes… {}s", run.began.elapsed().as_secs()),
                                Tone::Muted,
                            );
                        } else if ready {
                            style::status_row(ui, Tone::Good, "Ready", None);
                        } else {
                            style::status_row(
                                ui,
                                Tone::Warn,
                                "Missing (Direct3D 12 and the upscalers)",
                                None,
                            );
                        }
                    });
                },
            );
        });
        if let Some(outcome) = &self.runtimes_outcome {
            let (tone, text) = runtimes_note(outcome);
            ui.horizontal(|ui| {
                style::note(ui, text, tone);
                if let Some(log) = &outcome.log
                    && style::small_button(ui, "Open log").clicked()
                {
                    open_file(log);
                }
            });
        }
    }

    /// The pinned bottom bar: on the left the status line, why LAUNCH is
    /// greyed out and the close-on-launch option; on the right LAUNCH (and
    /// Stop). Returns whether the settings changed.
    fn bottom_panel(
        &mut self,
        ui: &mut egui::Ui,
        settings: &mut Settings,
        available: &Availability,
        vendor: Option<GpuVendor>,
        update_available: bool,
    ) -> bool {
        let mut save = false;
        let running = self.runner.is_running();
        let starting = self
            .launching
            .as_ref()
            .map(|launched| launched.began().elapsed().as_secs());
        if let Some(err) = &self.launch_error {
            style::banner(ui, Tone::Bad, err, None);
            ui.add_space(4.0);
        }
        if let Some(why) = self.backup_blocked.clone() {
            if style::banner(ui, Tone::Warn, &why, Some("Launch anyway")) {
                save |= self.do_launch(settings, true);
            }
            ui.add_space(4.0);
        }
        let blocker = self.launch_blocker(settings, available, running, vendor);
        let enabled = blocker.is_none();
        let animate = {
            let viewport = ui.ctx().input(|i| i.viewport().clone());
            style::play_animates(
                viewport.focused,
                viewport.minimized,
                running || self.vodka_running || self.larp_running,
            )
        };
        let button_width = 220.0;
        let stop_width = if running { 84.0 } else { 0.0 };
        let total = ui.available_width();
        let left_width = (total - button_width - stop_width - 24.0).max(120.0);
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(left_width, 48.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(status_text(
                                starting,
                                running,
                                self.runner.began().map(|began| began.elapsed().as_secs()),
                                self.runner.exited(),
                            ))
                            .size(style::size::BODY)
                            .color(style::TEXT),
                        )
                        .truncate(),
                    );
                    if let Some(reason) = &blocker {
                        ui.add(
                            egui::Label::new(style::small_text(reason.clone(), Tone::Warn))
                                .truncate(),
                        );
                    } else if update_available {
                        ui.add(
                            egui::Label::new(style::small_text(
                                "Update available — see Setup",
                                Tone::Accent,
                            ))
                            .truncate(),
                        );
                    }
                    if ui
                        .checkbox(
                            &mut settings.close_on_launch,
                            "Close launcher on launch (frees its video memory for the game)",
                        )
                        .changed()
                    {
                        save = true;
                    }
                },
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if style::play_button(
                    ui,
                    "LAUNCH",
                    egui::vec2(button_width, 48.0),
                    enabled,
                    blocker.as_deref(),
                    animate,
                )
                .clicked()
                {
                    save |= self.do_launch(settings, false);
                }
                if running && style::danger_button(ui, "Stop").clicked() {
                    self.runner.stop();
                }
            });
        });
        save
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    /// Every text a headless pass of the page draws, one per line.
    fn drawn(page: &mut VodkaPage, settings: &mut Settings, adapters: &[AdapterInfo]) -> String {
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
        // Three passes: egui lays panels and new areas out before painting.
        for _ in 0..3 {
            output = ctx.run_ui(egui::RawInput::default(), |ui| {
                page.show(ui, settings, adapters, true);
            });
            output.textures_delta.clear();
        }
        let mut lines = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut lines);
        }
        lines.join("\n")
    }

    fn card(name: &str, vendor_id: u32) -> AdapterInfo {
        AdapterInfo {
            name: name.into(),
            vendor_id,
            device_id: 1,
            dedicated_vram_bytes: 12 << 30,
            luid: 1,
            is_hardware: true,
            sm66: true,
            mesh_shaders: true,
            note: String::new(),
        }
    }

    fn nvidia() -> [AdapterInfo; 1] {
        [card("NVIDIA GeForce RTX 4070", 0x10DE)]
    }

    /// A temp tree: a game folder with its exe, and settings that point at it
    /// and at a VODKA home inside the tree (nothing of the machine's is looked
    /// at, and nothing is written outside it).
    fn fixture() -> (tempfile::TempDir, Settings, PathBuf) {
        let dir = tempfile::tempdir().expect("a temp dir");
        let game = dir.path().join("game");
        std::fs::create_dir_all(&game).expect("the game folder");
        std::fs::write(game.join("game_scarlett_master.exe"), b"MZ").expect("a game");
        let home = dir.path().join("vodka");
        let settings = Settings {
            game_dir: Some(game),
            vodka_home: Some(home.clone()),
            // The one-time merge of an earlier install's saves is not under test.
            saves_merge_checked: true,
            ..Default::default()
        };
        (dir, settings, home)
    }

    /// VODKA as installed: its exes, its settings app and script, the marker.
    fn install_into(home: &Path, tag: &str) {
        std::fs::create_dir_all(home.join("scripts")).expect("the scripts folder");
        std::fs::write(home.join("vodka.exe"), b"MZ").expect("an exe");
        std::fs::write(home.join("vodka-launcher.exe"), b"MZ").expect("a launcher");
        std::fs::write(home.join("scripts").join("get-runtimes.ps1"), "# script").expect("script");
        vodka::write_marker(
            home,
            &VodkaInstalled {
                tag: tag.to_string(),
                sha256: "a".repeat(64),
                installed_at: 1_800_000_000,
            },
        )
        .expect("a marker");
    }

    fn with_runtimes(home: &Path) {
        std::fs::create_dir_all(home.join("D3D12")).expect("the runtime folder");
        std::fs::write(home.join("D3D12").join("D3D12Core.dll"), b"MZ").expect("a dll");
    }

    fn release(tag: &str) -> VodkaRelease {
        VodkaRelease {
            tag: tag.to_string(),
            published: "2026-12-11T05:06:46Z".to_string(),
            zip_url: "https://example.invalid/vodka-win64.zip".to_string(),
            zip_size: 17_000_000,
            sha256: "b".repeat(64),
        }
    }

    /// A page that has read the home of these settings.
    fn page_for(settings: &Settings) -> VodkaPage {
        let mut page = VodkaPage::new();
        page.read_home(&settings.vodka_home_dir());
        page
    }

    fn ctx() -> egui::Context {
        egui::Context::default()
    }

    /// Waits (at most a few seconds) for `done` while ticking the page.
    fn tick_until(
        page: &mut VodkaPage,
        settings: &mut Settings,
        done: impl Fn(&VodkaPage) -> bool,
    ) {
        let ctx = ctx();
        for _ in 0..300 {
            page.tick(&ctx, settings);
            if done(page) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the page did not get there");
    }

    // -- the page in each state ------------------------------------------------

    #[test]
    fn not_installed_offers_install_and_holds_launch_back() {
        let (_dir, mut settings, _home) = fixture();
        let mut page = page_for(&settings);
        page.latest = Some(release("v0.5.5"));
        let launch_text = drawn(&mut page, &mut settings, &nvidia());
        assert!(launch_text.lines().any(|l| l == "VODKA"), "the hero: {launch_text}");
        assert!(
            launch_text.contains("Not installed — open Setup to install."),
            "{launch_text}"
        );
        assert!(launch_text.lines().any(|l| l == "Open Setup"), "{launch_text}");
        // LAUNCH is there, held back, and says why in the bar.
        assert!(launch_text.lines().any(|l| l == "LAUNCH"), "{launch_text}");
        assert!(launch_text.contains("VODKA is not installed."), "{launch_text}");
        assert_eq!(
            page.launch_blocker(&settings, &Ok(()), false, Some(GpuVendor::Nvidia))
                .as_deref(),
            Some("VODKA is not installed.")
        );
        // The Game card is the shared one, without larp.exe.
        assert!(launch_text.lines().any(|l| l == "GAME"), "{launch_text}");
        assert!(
            launch_text.contains("Game folder") && launch_text.contains("Game exe"),
            "{launch_text}"
        );
        assert!(!launch_text.contains("larp.exe"), "{launch_text}");
        assert!(launch_text.contains("Live saves"), "the saves row: {launch_text}");
        assert!(
            launch_text.contains("Saves link directly to AppData\\Local\\larp\\data"),
            "{launch_text}"
        );
        assert!(
            launch_text.contains("Back up now") && launch_text.contains("Open backups"),
            "{launch_text}"
        );
        assert!(launch_text.contains("Close launcher on launch"), "{launch_text}");

        // Setup sub-tab holds About, Install, Runtimes and Open VODKA's settings.
        page.sub = PortSubTab::Setup;
        let setup_text = drawn(&mut page, &mut settings, &nvidia());
        assert!(setup_text.contains(ABOUT), "{setup_text}");
        assert!(
            setup_text.contains("git.gtahub.st/ClemEsBot1/vodka-continued"),
            "{setup_text}"
        );
        assert!(
            setup_text.lines().any(|l| l == "Not installed"),
            "{setup_text}"
        );
        assert!(setup_text.contains("Install VODKA v0.5.5"), "{setup_text}");
        assert!(setup_text.contains("v0.5.5"), "the latest: {setup_text}");
        assert!(setup_text.contains("Check for updates"), "{setup_text}");
        assert!(setup_text.contains("Open folder"), "{setup_text}");
        assert!(setup_text.contains("Open VODKA's settings"), "{setup_text}");
    }

    #[test]
    fn continued_is_an_explicit_switch_and_never_blocks_the_original() {
        let (_dir, mut settings, home) = fixture();
        install_into(&home, "v0.9.2");
        with_runtimes(&home);
        let mut page = page_for(&settings);
        page.latest = Some(release("vodka-continued-1.1.4"));
        page.sub = PortSubTab::Setup;
        let text = drawn(&mut page, &mut settings, &nvidia());
        assert!(text.contains("Switch to Vodka Continued 1.1.4"), "{text}");
        assert!(text.contains("Back up your VODKA folder"), "{text}");
        assert!(text.contains("vodka-continued-win64.zip"), "{text}");
        assert!(page.run.is_none());
        assert_eq!(vodka::identity(&home), "vodka v0.9.2");
        assert!(
            page.launch_blocker(&settings, &Ok(()), false, Some(GpuVendor::Amd))
                .is_none()
        );
    }

    #[test]
    fn continued_is_ready_without_the_old_executables_on_radeon() {
        let (_dir, mut settings, home) = fixture();
        let tag = "vodka-continued-1.1.4";
        install_into(&home, tag);
        with_runtimes(&home);
        std::fs::rename(home.join("vodka.exe"), home.join(vodka::CONTINUED_EXE)).unwrap();
        std::fs::rename(
            home.join("vodka-launcher.exe"),
            home.join(vodka::CONTINUED_LAUNCHER),
        )
        .unwrap();
        let mut page = page_for(&settings);
        let amd = [card("AMD Radeon RX 9070 XT", 0x1002)];
        page.latest = Some(release(tag));
        let text = drawn(&mut page, &mut settings, &amd);
        assert!(text.contains("Vodka Continued"), "{text}");
        assert!(text.contains("supports FSR"), "{text}");
        assert!(!text.contains("experimental in v0.7.0+"), "{text}");
        assert!(
            page.launch_blocker(&settings, &Ok(()), false, Some(GpuVendor::Amd))
                .is_none()
        );
        page.sub = PortSubTab::Setup;
        let text = drawn(&mut page, &mut settings, &amd);
        assert!(text.contains("Up to date"), "{text}");
        page.latest = Some(release("vodka-continued-1.1.5"));
        let text = drawn(&mut page, &mut settings, &amd);
        assert!(text.contains("Update to 1.1.5"), "{text}");
        assert!(!text.contains("Switch to"), "{text}");
    }

    #[test]
    fn without_the_newest_release_the_install_button_waits() {
        let (_dir, mut settings, _home) = fixture();
        let mut page = page_for(&settings);
        page.sub = PortSubTab::Setup;
        let text = drawn(&mut page, &mut settings, &nvidia());
        assert!(text.contains("not checked yet"), "{text}");
        assert!(
            text.lines().any(|l| l == "Install Vodka Continued"),
            "{text}"
        );
        // A failed check says so calmly.
        page.check_error = Some(vodka::UNREACHABLE.to_string());
        let text = drawn(&mut page, &mut settings, &nvidia());
        assert!(text.contains(vodka::UNREACHABLE), "{text}");
        // And the way by hand is there.
        assert!(text.contains("Open download page"), "{text}");
        assert!(text.contains("Install from zip…"), "{text}");
    }

    #[test]
    fn a_picked_zip_without_its_checksum_is_refused_and_a_closed_dialog_is_nothing() {
        let (dir, mut settings, home) = fixture();
        install_into(&home, "v0.9.2");
        let mut page = page_for(&settings);
        page.auto_failed = true;
        let (tx, rx) = channel();
        tx.send(None).expect("sent");
        page.pick_zip = Some(rx);
        tick_until(&mut page, &mut settings, |page| page.pick_zip.is_none());
        assert!(page.run.is_none() && page.result.is_none());
        let (tx, rx) = channel();
        tx.send(Some(local_zip(dir.path()))).expect("sent");
        page.pick_zip = Some(rx);
        tick_until(&mut page, &mut settings, |page| page.result.is_some());
        assert_eq!(page.result, Some(Err(vodka::LOCAL_UNVERIFIED.to_string())));
        assert_eq!(
            vodka::read_installed(&home).map(|installed| installed.tag),
            Some("v0.9.2".to_string())
        );
    }

    #[test]
    fn installed_without_runtimes_offers_the_download_and_holds_launch_back() {
        let (_dir, mut settings, home) = fixture();
        install_into(&home, "v0.5.5");
        let mut page = page_for(&settings);
        page.latest = Some(release("v0.5.5"));
        let launch_text = drawn(&mut page, &mut settings, &nvidia());
        assert!(launch_text.contains("Runtimes missing"), "{launch_text}");
        assert!(
            launch_text.contains("VODKA's runtimes are missing: download them first."),
            "the reason in the bar: {launch_text}"
        );
        page.sub = PortSubTab::Setup;
        let text = drawn(&mut page, &mut settings, &nvidia());
        assert!(text.lines().any(|l| l == "v0.5.5"), "the tag: {text}");
        assert!(text.contains("Up to date"), "{text}");
        assert!(text.contains("Download runtimes"), "{text}");
        assert!(
            text.contains("Missing (Direct3D 12 and the upscalers)"),
            "{text}"
        );
        assert_eq!(
            page.launch_blocker(&settings, &Ok(()), false, Some(GpuVendor::Nvidia))
                .as_deref(),
            Some("VODKA's runtimes are missing: download them first.")
        );
        assert!(!text.contains("Not installed"), "{text}");
    }

    #[test]
    fn installed_with_runtimes_and_a_game_enables_launch() {
        let (_dir, mut settings, home) = fixture();
        install_into(&home, "v0.5.5");
        with_runtimes(&home);
        let mut page = page_for(&settings);
        page.latest = Some(release("v0.5.5"));
        let text = drawn(&mut page, &mut settings, &nvidia());
        assert!(text.lines().any(|l| l == "Ready"), "{text}");
        assert!(text.lines().any(|l| l == "LAUNCH"), "{text}");
        assert!(text.contains("Not running"), "{text}");
        assert_eq!(
            page.launch_blocker(&settings, &Ok(()), false, Some(GpuVendor::Nvidia)),
            None
        );
        // The reasons, one by one, in their order.
        assert_eq!(
            page.launch_blocker(
                &settings,
                &Err("No.".into()),
                false,
                Some(GpuVendor::Nvidia)
            )
            .as_deref(),
            Some("No."),
            "the card first"
        );
        assert_eq!(
            page.launch_blocker(&settings, &Ok(()), true, Some(GpuVendor::Nvidia))
                .as_deref(),
            Some("VODKA is already running")
        );
        let mut busy = page_for(&settings);
        busy.vodka_running = true;
        assert_eq!(
            busy.launch_blocker(&settings, &Ok(()), false, Some(GpuVendor::Nvidia))
                .as_deref(),
            Some("VODKA is already running")
        );
        let mut larp = page_for(&settings);
        larp.larp_running = true;
        assert_eq!(
            larp.launch_blocker(&settings, &Ok(()), false, Some(GpuVendor::Nvidia))
                .as_deref(),
            Some("larp is running: close the game first")
        );
        let no_game = Settings {
            game_dir: None,
            game_exe: None,
            ..settings.clone()
        };
        assert_eq!(
            page.launch_blocker(&no_game, &Ok(()), false, Some(GpuVendor::Nvidia))
                .as_deref(),
            Some("No game executable selected.")
        );
        // The bar shows the reason it holds LAUNCH back.
        let text = drawn(&mut busy, &mut settings, &nvidia());
        assert!(text.contains("VODKA is already running"), "{text}");
    }

    #[test]
    fn an_update_shows_its_tag_and_the_installed_one() {
        let (_dir, mut settings, home) = fixture();
        install_into(&home, "v0.5.4");
        with_runtimes(&home);
        let mut page = page_for(&settings);
        page.latest = Some(release("v0.5.5"));
        let launch_text = drawn(&mut page, &mut settings, &nvidia());
        assert!(launch_text.contains("Setup (update)"), "{launch_text}");
        assert!(launch_text.contains("Update available — see Setup"), "{launch_text}");
        page.sub = PortSubTab::Setup;
        let text = drawn(&mut page, &mut settings, &nvidia());
        assert!(text.contains("Update to v0.5.5"), "{text}");
        assert!(text.lines().any(|l| l == "v0.5.4"), "{text}");
        assert!(!text.contains("Up to date"), "{text}");
        // Launch is not held back by an update waiting.
        assert_eq!(
            page.launch_blocker(&settings, &Ok(()), false, Some(GpuVendor::Nvidia)),
            None
        );
    }

    #[test]
    fn an_install_in_progress_shows_its_stage_a_cancel_and_holds_launch_back() {
        let (_dir, mut settings, home) = fixture();
        install_into(&home, "v0.5.4");
        with_runtimes(&home);
        let mut page = page_for(&settings);
        page.latest = Some(release("v0.5.5"));
        let progress = Arc::new(Progress::default());
        progress.set_stage(Stage::Downloading);
        progress.set_total(17_000_000);
        progress.add_done(5_000_000);
        let (_keep_open, rx) = channel();
        page.run = Some(InstallRun {
            progress,
            rx,
        });
        page.sub = PortSubTab::Setup;
        let text = drawn(&mut page, &mut settings, &nvidia());
        assert!(text.contains("Downloading 5 / 17 MB"), "{text}");
        assert!(text.lines().any(|l| l == "Cancel"), "{text}");
        assert!(!text.contains("Update to"), "no second install: {text}");
        assert_eq!(
            page.launch_blocker(&settings, &Ok(()), false, Some(GpuVendor::Nvidia))
                .as_deref(),
            Some("VODKA is being installed")
        );
        // Cancel reaches the install's progress.
        page.cancel_install();
        assert!(page.run.as_ref().expect("a run").progress.is_cancelled());
    }

    #[test]
    fn a_runtimes_download_shows_a_spinner_line_then_its_outcome_and_log() {
        let (_dir, mut settings, home) = fixture();
        install_into(&home, "v0.5.5");
        let mut page = page_for(&settings);
        let (tx, rx) = channel();
        page.runtimes = Some(RuntimesRun {
            rx,
            began: Instant::now(),
        });
        page.sub = PortSubTab::Setup;
        let text = drawn(&mut page, &mut settings, &nvidia());
        assert!(text.contains("Downloading runtimes…"), "{text}");
        assert_eq!(
            page.launch_blocker(&settings, &Ok(()), false, Some(GpuVendor::Nvidia))
                .as_deref(),
            Some("The runtimes are downloading")
        );
        // It ends: the outcome and the log button appear.
        let log = home.join("runtimes.log");
        tx.send(RuntimesOutcome {
            log: Some(log),
            exit_code: Some(0),
            error: None,
        })
        .expect("sent");
        let ctx = ctx();
        page.poll_runtimes(&ctx);
        assert!(page.runtimes.is_none());
        let text = drawn(&mut page, &mut settings, &nvidia());
        assert!(text.contains("Runtimes downloaded and verified."), "{text}");
        assert!(text.lines().any(|l| l == "Open log"), "{text}");
        // A failure says its code, a start failure its reason.
        let failed = RuntimesOutcome {
            log: None,
            exit_code: Some(1),
            error: None,
        };
        assert_eq!(
            runtimes_note(&failed),
            (
                Tone::Bad,
                "The runtimes download failed (exit code 1); the log says why.".to_string()
            )
        );
        let unstarted = RuntimesOutcome {
            log: None,
            exit_code: None,
            error: Some("could not start it: not found".into()),
        };
        assert!(
            runtimes_note(&unstarted)
                .1
                .contains("could not start it: not found")
        );
    }

    #[test]
    fn a_launch_held_back_by_a_failed_backup_offers_launch_anyway() {
        let (_dir, mut settings, home) = fixture();
        install_into(&home, "v0.5.5");
        with_runtimes(&home);
        let mut page = page_for(&settings);
        let text = drawn(&mut page, &mut settings, &nvidia());
        assert!(!text.contains("Launch anyway"), "{text}");
        page.backup_blocked = Some(
            "The saves could not be backed up before switching runner (disk full)".to_string(),
        );
        let text = drawn(&mut page, &mut settings, &nvidia());
        assert!(
            text.contains("The saves could not be backed up before switching runner (disk full)"),
            "{text}"
        );
        assert!(text.lines().any(|l| l == "Launch anyway"), "{text}");
        page.launch_error = Some("VODKA exited with code 3 after 2s. Log: x".to_string());
        let text = drawn(&mut page, &mut settings, &nvidia());
        assert!(text.contains("VODKA exited with code 3 after 2s"), "{text}");
    }

    // -- the automatic checks --------------------------------------------------

    #[test]
    fn the_page_looks_for_a_release_on_its_first_show_and_after_six_hours() {
        let now = 1_800_000_000;
        let mut page = VodkaPage::new();
        // Nothing known yet: look, whatever the last check says.
        assert!(page.wants_check(None, now));
        assert!(page.wants_check(Some(now - 60), now));
        // Known and fresh: no; over six hours old: yes.
        page.latest = Some(release("v0.5.5"));
        assert!(!page.wants_check(Some(now - 60), now));
        assert!(!page.wants_check(Some(now - 6 * 3600), now));
        assert!(page.wants_check(Some(now - 6 * 3600 - 1), now));
        assert!(page.wants_check(None, now));
        // Not while one is running, an install runs, or one failed by itself.
        let (_keep, rx) = channel();
        page.check = Some(rx);
        assert!(!page.wants_check(None, now));
        page.check = None;
        page.auto_failed = true;
        assert!(!page.wants_check(None, now));
        page.auto_failed = false;
        let (_keep, rx) = channel();
        page.run = Some(InstallRun {
            progress: Arc::new(Progress::default()),
            rx,
        });
        assert!(!page.wants_check(None, now));
    }

    #[test]
    fn a_check_is_collected_with_its_time_and_a_failure_is_told_calmly() {
        let (_dir, mut settings, _home) = fixture();
        let mut page = page_for(&settings);
        page.start_check_with(true, || Ok(release("v0.5.5")));
        assert!(page.check.is_some());
        tick_until(&mut page, &mut settings, |page| page.check.is_none());
        assert_eq!(
            page.latest.as_ref().map(|latest| latest.tag.as_str()),
            Some("v0.5.5")
        );
        assert!(
            settings
                .vodka_last_check
                .is_some_and(|at| at > 1_700_000_000)
        );
        assert_eq!(page.check_error, None);
        // A failing one: the calm line, the time left alone, and an automatic
        // failure is not tried again by itself.
        let before = settings.vodka_last_check;
        let mut page = page_for(&settings);
        page.start_check_with(false, || Err(ReleaseError::Network("down".into())));
        tick_until(&mut page, &mut settings, |page| page.check.is_none());
        assert_eq!(page.check_error.as_deref(), Some(vodka::UNREACHABLE));
        assert!(page.latest.is_none());
        assert!(page.auto_failed);
        assert_eq!(settings.vodka_last_check, before);
        // The button's own check clears that and asks again.
        page.start_check_with(true, || Ok(release("v0.5.6")));
        assert!(!page.auto_failed);
        tick_until(&mut page, &mut settings, |page| page.check.is_none());
        assert_eq!(page.check_error, None);
    }

    // -- install and runtimes, end to end on local files -------------------------

    /// A package zip like the real one, flat.
    fn local_zip(dir: &Path) -> PathBuf {
        let path = dir.join("vodka-win64.zip");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&path).expect("a zip"));
        for (name, content) in [
            ("vodka.exe", "MZ vodka"),
            ("vodka-launcher.exe", "MZ launcher"),
            ("scripts/get-runtimes.ps1", "# script"),
        ] {
            writer
                .start_file(name, SimpleFileOptions::default())
                .expect("an entry");
            writer.write_all(content.as_bytes()).expect("content");
        }
        writer.finish().expect("finished");
        path
    }

    fn fake_runtimes(_home: &Path) -> Receiver<RuntimesOutcome> {
        let (tx, rx) = channel();
        tx.send(RuntimesOutcome {
            log: None,
            exit_code: Some(0),
            error: None,
        })
        .expect("sent");
        rx
    }

    #[test]
    fn a_finished_install_reads_the_home_and_starts_the_runtimes_by_itself() {
        let (dir, mut settings, home) = fixture();
        let zip = local_zip(dir.path());
        let mut release = release("v0.5.5");
        release.sha256 = crate::larp_release::sha256_file(&zip).expect("a hash");
        let mut page = page_for(&settings);
        page.runtimes_starter = fake_runtimes;
        assert!(page.installed.is_none());
        let started = page.start_install_with(
            release.clone(),
            home.clone(),
            move |release, home, progress| vodka::install_zip(&zip, release, home, &[], progress),
        );
        assert!(started);
        assert!(page.run.is_some());
        // No second run while one is going.
        assert!(!page.start_install_with(release, home.clone(), |_, _, _| unreachable!()));
        tick_until(&mut page, &mut settings, |page| {
            page.run.is_none() && page.runtimes_outcome.is_some()
        });
        assert_eq!(
            page.result,
            Some(Ok("VODKA v0.5.5 is installed.".to_string()))
        );
        assert_eq!(
            page.installed.as_ref().map(|i| i.tag.as_str()),
            Some("v0.5.5")
        );
        assert!(home.join("vodka.exe").is_file());
        // The runtimes were missing, so their download started and ended.
        assert!(page.runtimes_outcome.as_ref().is_some_and(|o| o.ok()));
        assert!(!page.runtimes_pending);
        // The page now offers neither install nor update.
        page.latest = Some(self::release("v0.5.5"));
        page.sub = PortSubTab::Setup;
        let text = drawn(&mut page, &mut settings, &nvidia());
        assert!(text.contains("Up to date"), "{text}");
        assert!(text.contains("Runtimes downloaded and verified."), "{text}");
    }

    #[test]
    fn a_finished_install_leaves_ready_runtimes_alone_and_a_failure_is_calm() {
        let (_dir, mut settings, home) = fixture();
        with_runtimes(&home);
        let mut page = page_for(&settings);
        page.runtimes_starter = |_| panic!("the runtimes are there: nothing to download");
        // The install ends well on a home whose runtimes are already there.
        let ok_home = home.clone();
        page.start_install_with(release("v0.5.5"), home.clone(), move |_, _, _| {
            install_into(&ok_home, "v0.5.5");
            Ok(VodkaReport::default())
        });
        tick_until(&mut page, &mut settings, |page| page.run.is_none());
        assert!(page.result.as_ref().is_some_and(|r| r.is_ok()));
        assert!(page.runtimes_outcome.is_none() && page.runtimes.is_none());
        // One that fails says so calmly and starts nothing.
        let mut page = page_for(&settings);
        page.runtimes_starter = |_| panic!("no runtimes after a failed install");
        page.start_install_with(release("v0.5.6"), home.clone(), |_, _, _| {
            Err(ReleaseError::VodkaRunning)
        });
        tick_until(&mut page, &mut settings, |page| page.run.is_none());
        assert_eq!(
            page.result,
            Some(Err(
                "VODKA is running: close the game and VODKA's settings app, then try again."
                    .to_string()
            ))
        );
        assert!(!page.runtimes_pending);
        page.sub = PortSubTab::Setup;
        let text = drawn(&mut page, &mut settings, &nvidia());
        assert!(text.contains("then try again."), "{text}");
    }

    #[test]
    fn the_runtimes_button_logs_through_the_starter_and_needs_the_script() {
        let (_dir, settings, home) = fixture();
        install_into(&home, "v0.5.5");
        let mut page = page_for(&settings);
        page.runtimes_starter = fake_runtimes;
        page.start_runtimes(&home);
        assert!(page.runtimes.is_some());
        // Not twice at once.
        let began = page.runtimes.as_ref().map(|run| run.began);
        page.start_runtimes(&home);
        assert_eq!(page.runtimes.as_ref().map(|run| run.began), began);
        // Without the script it says so and starts nothing.
        std::fs::remove_file(home.join("scripts").join("get-runtimes.ps1")).expect("removed");
        let mut page = page_for(&settings);
        page.runtimes_starter = |_| panic!("no script, no start");
        page.start_runtimes(&home);
        assert!(page.runtimes.is_none());
        assert!(
            page.runtimes_outcome
                .as_ref()
                .and_then(|o| o.error.as_deref())
                .is_some_and(|why| why.contains("script is missing"))
        );
    }

    // -- the launch flow ---------------------------------------------------------

    /// The first, fake way to start: it records the command and starts nothing.
    fn recording_spawner(
        page: &mut VodkaPage,
        spec: &LaunchSpec,
        close_on_launch: bool,
    ) -> Result<(), String> {
        page.log_view.push(format!(
            "{} | {} | cwd {} | close {close_on_launch}",
            spec.program.display(),
            spec.args.join(" "),
            spec.cwd.display()
        ));
        Ok(())
    }

    fn failing_spawner(_: &mut VodkaPage, _: &LaunchSpec, _: bool) -> Result<(), String> {
        Err("it would not start".to_string())
    }

    #[test]
    fn the_runner_is_named_vodka_and_its_tag() {
        let (_dir, settings, home) = fixture();
        assert_eq!(vodka::identity(&home), "vodka");
        install_into(&home, "v0.5.5");
        let backups = tempfile::tempdir().expect("a temp dir");
        let prepared =
            prepare(&settings, false, None, backups.path(), "20261211-120000").expect("prepared");
        assert_eq!(prepared.identity, "vodka v0.5.5");
        assert_eq!(prepared.backup, None, "the first launch has no backup");
    }

    #[test]
    fn switching_from_larp_backs_the_saves_up_and_the_same_runner_does_not() {
        let (dir, mut settings, home) = fixture();
        install_into(&home, "v0.5.5");
        let saves_dir = dir.path().join("shared-saves");
        std::fs::create_dir_all(saves_dir.join("7952987A").join("saves")).expect("saves");
        std::fs::write(
            saves_dir.join("7952987A").join("saves").join("slot1"),
            b"progress",
        )
        .expect("a save");
        let backups = dir.path().join("backups");
        // The last launch was larp's: a backup is asked for and made.
        settings.last_runner = Some("larp v1.2.4 Standard package".to_string());
        let prepared = prepare(
            &settings,
            false,
            Some(&saves_dir),
            &backups,
            "20261211-120000",
        )
        .expect("prepared");
        assert_eq!(prepared.identity, "vodka v0.5.5");
        let zip = prepared.backup.expect("a backup of the saves");
        assert!(zip.is_file(), "{}", zip.display());
        assert!(zip.starts_with(&backups));
        // "Launch anyway" goes on without it.
        let skipped = prepare(
            &settings,
            true,
            Some(&saves_dir),
            &dir.path().join("none"),
            "20261211-120001",
        )
        .expect("prepared");
        assert_eq!(skipped.backup, None);
        assert!(!dir.path().join("none").exists());
        // The same runner again: nothing to back up.
        settings.last_runner = Some("vodka v0.5.5".to_string());
        let again = prepare(
            &settings,
            false,
            Some(&saves_dir),
            &dir.path().join("none"),
            "20261211-120002",
        )
        .expect("prepared");
        assert_eq!(again.backup, None);
        // A failing backup holds the launch back, with its words.
        settings.last_runner = Some("larp v1.2.4 Standard package".to_string());
        let blocked = dir.path().join("a-file-not-a-folder");
        std::fs::write(&blocked, b"x").expect("a file");
        let why = prepare(
            &settings,
            false,
            Some(&saves_dir),
            &blocked,
            "20261211-120003",
        )
        .expect_err("the backups folder cannot be made");
        assert!(
            why.starts_with("The saves could not be backed up before switching runner"),
            "{why}"
        );
    }

    #[test]
    fn a_launch_starts_vodka_remembers_the_runner_and_a_failure_does_not() {
        let (dir, mut settings, home) = fixture();
        install_into(&home, "v0.5.5");
        with_runtimes(&home);
        settings.last_runner = Some("larp v1.2.4 Standard package".to_string());
        settings.close_on_launch = true;
        let game = dir
            .path()
            .join("game")
            .join("game_scarlett_master.exe")
            .display()
            .to_string();
        let mut page = page_for(&settings);
        page.spawner = recording_spawner;
        let save = page.do_launch(&mut settings, false);
        assert!(save, "the runner changed: settings.toml is to be saved");
        assert_eq!(settings.last_runner.as_deref(), Some("vodka v0.5.5"));
        assert_eq!(page.launch_error, None);
        assert_eq!(page.backup_blocked, None);
        assert_eq!(
            page.log_view,
            [format!(
                "{} | run {game} --execute | cwd {} | close true",
                home.join("vodka.exe").display(),
                home.display()
            )]
        );
        // Attached to the launcher when it stays open.
        settings.close_on_launch = false;
        page.log_view.clear();
        assert!(page.do_launch(&mut settings, false));
        assert!(
            page.log_view[0].ends_with("close false"),
            "{:?}",
            page.log_view
        );
        // A start that fails says why and keeps the last runner as it was.
        settings.last_runner = Some("larp v1.2.4 Standard package".to_string());
        let mut failing = page_for(&settings);
        failing.spawner = failing_spawner;
        failing.do_launch(&mut settings, false);
        assert_eq!(failing.launch_error.as_deref(), Some("it would not start"));
        assert_eq!(
            settings.last_runner.as_deref(),
            Some("larp v1.2.4 Standard package")
        );
        // Not installed: the launch's own error, nothing spawned.
        std::fs::remove_file(home.join("vodka.exe")).expect("removed");
        let mut missing = page_for(&settings);
        missing.spawner = |_, _, _| panic!("nothing to start");
        missing.do_launch(&mut settings, false);
        assert_eq!(
            missing.launch_error.as_deref(),
            Some("VODKA is not installed.")
        );
    }

    #[test]
    fn the_game_rows_set_the_one_game_both_launchers_use() {
        let (dir, mut settings, _home) = fixture();
        let mut page = VodkaPage::new();
        // "Auto" forgets an explicit exe.
        settings.game_exe = Some(dir.path().join("game").join("game_scarlett_master.exe"));
        assert!(page.path_action(PathAction::ClearGameExe, &mut settings));
        assert_eq!(settings.game_exe, None);
        // A dialog's folder becomes the game folder (and drops an exe from
        // elsewhere), an exe the explicit one.
        let (tx, rx) = channel();
        page.browse = Some((true, rx));
        let other = dir.path().join("other-game");
        std::fs::create_dir_all(&other).expect("a folder");
        tx.send(Some(other.clone())).expect("sent");
        assert!(page.browse_poll(&mut settings));
        assert_eq!(settings.game_dir, Some(other.clone()));
        assert!(page.browse.is_none());
        let exe = other.join("game_scarlett_master.exe");
        std::fs::write(&exe, b"MZ").expect("an exe");
        let (tx, rx) = channel();
        page.browse = Some((false, rx));
        tx.send(Some(exe.clone())).expect("sent");
        assert!(page.browse_poll(&mut settings));
        assert_eq!(settings.game_exe, Some(exe));
        // A cancelled dialog changes nothing.
        let (tx, rx) = channel();
        page.browse = Some((true, rx));
        tx.send(None).expect("sent");
        assert!(!page.browse_poll(&mut settings));
        assert!(page.browse.is_none());
    }

    #[test]
    fn amd_allows_v0_7_0_and_blocks_older_releases_with_experimental_notice() {
        let (_dir, mut settings, home) = fixture();
        install_into(&home, "v0.6.3");
        with_runtimes(&home);
        let mut page = page_for(&settings);
        let amd = [card("AMD Radeon RX 9070 XT", 0x1002)];
        let text = drawn(&mut page, &mut settings, &amd);
        assert!(
            text.contains("AMD Radeon (RDNA 2+) support is experimental in v0.7.0+"),
            "{text}"
        );
        assert!(
            text.contains("VODKA v0.6.3 crashes on AMD cards: update to v0.7.0 or newer first."),
            "{text}"
        );
        assert_eq!(
            page.launch_blocker(&settings, &Ok(()), false, Some(GpuVendor::Amd))
                .as_deref(),
            Some("VODKA v0.6.3 crashes on AMD cards: update to v0.7.0 or newer first.")
        );

        // Once updated to v0.7.0+, AMD launches cleanly.
        install_into(&home, "v0.7.0");
        page.home_seen = None;
        page.read_home(&home);
        let text = drawn(&mut page, &mut settings, &amd);
        assert!(
            text.contains("AMD Radeon (RDNA 2+) support is experimental in v0.7.0+"),
            "{text}"
        );
        assert_eq!(
            page.launch_blocker(&settings, &Ok(()), false, Some(GpuVendor::Amd)),
            None
        );

        install_into(&home, "v0.7.1");
        page.home_seen = None;
        page.read_home(&home);
        let _ = drawn(&mut page, &mut settings, &amd);
        assert_eq!(
            page.launch_blocker(&settings, &Ok(()), false, Some(GpuVendor::Amd)),
            None
        );
    }

    #[test]
    fn vodka_page_exposes_launch_options_and_isolated_settings_sub_tab() {
        let (_dir, mut settings, home) = fixture();
        install_into(&home, "v0.7.0");
        with_runtimes(&home);
        let ini_dir = home.join("data").join("7952987A");
        std::fs::create_dir_all(&ini_dir).expect("ini dir");
        std::fs::write(
            ini_dir.join("settings.ini"),
            "[picture]\n; Frame rate\n; Values: default, 60. LARP_FRAME_RATE wins over it.\nframe_rate = 60\n",
        )
        .expect("write ini");

        let mut page = page_for(&settings);
        let nv = nvidia();
        let launch_text = drawn(&mut page, &mut settings, &nv);
        assert!(launch_text.contains("GRAPHICS"), "{launch_text}");
        assert!(launch_text.contains("MEMORY"), "{launch_text}");
        assert!(launch_text.contains("Display"), "{launch_text}");
        assert!(launch_text.contains("FPS cap"), "{launch_text}");
        assert!(launch_text.contains("Upscaler"), "{launch_text}");
        assert!(launch_text.contains("Borderless fullscreen"), "{launch_text}");
        assert!(launch_text.contains("Live saves"), "{launch_text}");

        page.sub = PortSubTab::Setup;
        let setup_text = drawn(&mut page, &mut settings, &nv);
        assert!(setup_text.contains(ABOUT), "{setup_text}");
        assert!(setup_text.contains("INSTALL"), "{setup_text}");
        assert!(setup_text.contains("RUNTIMES"), "{setup_text}");

        page.sub = PortSubTab::Settings;
        let settings_text = drawn(&mut page, &mut settings, &nv);
        assert!(settings_text.contains("Reset to defaults"), "{settings_text}");
        assert!(settings_text.contains("Frame rate"), "{settings_text}");
    }

    /// The Memory card starts with the 8 GB card switch; on a card of 8 GB
    /// the note suggests it until it is on, and a bigger card gets no note.
    #[test]
    fn the_memory_card_offers_the_8_gb_card_setting() {
        let (_dir, mut settings, home) = fixture();
        install_into(&home, "v0.7.7");
        with_runtimes(&home);
        let note = "NVIDIA GeForce RTX 3070 has 8 GB of video memory: turn this on.";
        let mut small = card("NVIDIA GeForce RTX 3070", 0x10DE);
        small.dedicated_vram_bytes = 8 << 30;
        let small = [small];

        let mut page = page_for(&settings);
        let text = drawn(&mut page, &mut settings, &small);
        assert!(text.contains(vodka_8gb::LABEL), "{text}");
        assert!(text.contains(vodka_8gb::HINT), "{text}");
        assert!(text.contains(note), "{text}");

        // No settings.ini yet: the Series S profile alone turns it on.
        settings.larp.profile = settings::LarpProfile::SeriesS;
        let text = drawn(&mut page, &mut settings, &small);
        assert!(text.contains(vodka_8gb::LABEL), "{text}");
        assert!(!text.contains(note), "{text}");

        settings.larp.profile = settings::LarpProfile::SeriesX;
        let text = drawn(&mut page, &mut settings, &nvidia());
        assert!(text.contains(vodka_8gb::LABEL), "{text}");
        assert!(!text.contains("of video memory: turn this on."), "{text}");
    }
}
