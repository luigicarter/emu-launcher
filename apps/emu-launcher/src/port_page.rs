//! Reusable UI page for first-class community ports (`Darner`, `larp-amd`,
//! `MiniXS`), exposing **Launch | Settings** sub-tabs, Launch options, per-port
//! `settings.ini` editing, strict SHA-256 installation/updates, setup actions,
//! shared saves with automatic backups + standalone save import, and launching.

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
use crate::port_release::{
    PortAction, PortInstalled, PortRelease, PortReport, calm_error, check_latest, decide,
    identity, install, port_running_in, read_installed,
};
use crate::ports::{self, PortId, PortSpec, SetupAction};
use crate::saves;
use crate::settings::larp_ini::{IniSession, any_other_runner_running, running_port_images};
use crate::settings::larp_settings_tab::{TabState, port_game_settings_tab};
use crate::settings::larp_ui::{
    self, PathAction, PortSubTab, StandaloneImportState, game_path_rows, port_saves_controls,
};
use crate::settings::{self, GpuVendor, Settings};
use crate::style::{self, ButtonKind, Tone};
use crate::vodka_page::{
    gated_button, link, open_file, open_folder, open_url, primary_install_button,
};
use crate::vodka_release::RuntimesOutcome;

const RECHECK_AFTER: u64 = 6 * 3600;

type Spawner = fn(&mut PortPage, &LaunchSpec, &str, bool) -> Result<(), String>;

struct InstallRun {
    progress: Arc<Progress>,
    rx: Receiver<Result<PortReport, ReleaseError>>,
    tag: String,
}

struct SetupRun {
    label: &'static str,
    rx: Receiver<RuntimesOutcome>,
    began: Instant,
}

/// UI state for one community port tab (`Darner`, `larp-amd`, or `MiniXS`).
pub struct PortPage {
    pub port: PortId,
    pub sub: PortSubTab,
    runner: launch::Runner,
    launching: Option<launch::Launched>,
    log_view: Vec<String>,
    autoscroll: bool,
    launch_error: Option<String>,
    backup_blocked: Option<String>,
    browse: Option<(bool, Receiver<Option<PathBuf>>)>,
    home_seen: Option<PathBuf>,
    last_read: Option<Instant>,
    installed: Option<PortInstalled>,
    latest: Option<PortRelease>,
    check: Option<Receiver<Result<PortRelease, ReleaseError>>>,
    check_manual: bool,
    check_error: Option<String>,
    auto_failed: bool,
    run: Option<InstallRun>,
    result: Option<Result<String, String>>,
    setup_run: Option<SetupRun>,
    setup_outcome: Option<(&'static str, RuntimesOutcome)>,
    d3d12_pending: bool,
    port_running: bool,
    other_running: bool,
    running_checked: Option<Instant>,
    shown_at: Option<Instant>,
    ini: IniSession,
    ini_tab: TabState,
    saves_ui: StandaloneImportState,
    spawner: Spawner,
}

fn emulator_for(port: PortId) -> Emulator {
    match port {
        PortId::Darner => Emulator::Darner,
        PortId::LarpAmd => Emulator::LarpAmd,
        PortId::MiniXs => Emulator::MiniXs,
    }
}

fn persist(settings: &Settings) {
    if cfg!(test) {
        return;
    }
    if let Err(err) = settings.save() {
        eprintln!("emu launcher: saving the settings failed: {err:#}");
    }
}

fn spawn_real(
    page: &mut PortPage,
    spec: &LaunchSpec,
    log_folder: &str,
    close_on_launch: bool,
) -> Result<(), String> {
    let logs = settings::logs_dir(log_folder);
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

fn setup_note(label: &str, outcome: &RuntimesOutcome) -> (Tone, String) {
    if outcome.ok() {
        return (Tone::Good, format!("{label} completed."));
    }
    match (&outcome.error, outcome.exit_code) {
        (Some(why), _) => (Tone::Bad, format!("{label} failed: {why}")),
        (None, Some(code)) => (
            Tone::Bad,
            format!("{label} exited with code {code}; check the log."),
        ),
        (None, None) => (
            Tone::Bad,
            format!("{label} ended without an exit code; check the log."),
        ),
    }
}

/// Companion runtime folders/files detected beside `port`'s exe or home.
fn detected_companions(port: PortId, home: &Path) -> Vec<&'static str> {
    let exe_dir = ports::exe_dir(port, home);
    let mut roots = vec![exe_dir];
    if roots[0] != home {
        roots.push(home.to_path_buf());
    }
    let has_dir = |name: &str| roots.iter().any(|r| r.join(name).is_dir());
    let has_mfg = roots
        .iter()
        .any(|r| r.join("mfg").join("MFGUnlocker.dll").is_file());
    let mut found = Vec::new();
    if has_dir("dlss") {
        found.push("dlss");
    }
    if has_dir("fsr") {
        found.push("fsr");
    }
    if has_dir("streamline") {
        found.push("streamline");
    }
    if has_dir("shader-replace") {
        found.push("shader-replace");
    }
    if has_mfg {
        found.push("MFGUnlocker");
    }
    found
}

impl PortPage {
    pub fn new(port: PortId) -> PortPage {
        PortPage {
            port,
            sub: PortSubTab::Launch,
            runner: launch::Runner::new(),
            launching: None,
            log_view: Vec::new(),
            autoscroll: true,
            launch_error: None,
            backup_blocked: None,
            browse: None,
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
            setup_run: None,
            setup_outcome: None,
            d3d12_pending: false,
            port_running: false,
            other_running: false,
            running_checked: None,
            shown_at: None,
            ini: IniSession::new(),
            ini_tab: TabState::default(),
            saves_ui: StandaloneImportState::default(),
            spawner: spawn_real,
        }
    }

    fn meta(&self) -> &'static PortSpec {
        ports::spec(self.port)
    }

    /// Cancels an active download/install when the window closes.
    pub fn on_exit(&mut self) {
        self.cancel_install();
    }

    /// Whether a launch or survival-window check is active.
    pub fn launch_active(&mut self) -> bool {
        self.runner.is_running() || self.launching.is_some()
    }

    /// Whether an install or setup action is modifying the port folder.
    pub fn busy(&self) -> bool {
        self.run.is_some() || self.setup_run.is_some()
    }

    fn cancel_install(&mut self) {
        if let Some(run) = &self.run {
            run.progress.cancel();
        }
    }

    /// Advances background work for this port every frame.
    pub fn tick(&mut self, ctx: &egui::Context, settings: &mut Settings) -> bool {
        let mut save = false;
        self.runner_poll(ctx);
        self.launch_poll(ctx);
        let home = settings.port_home_dir(self.port);
        self.read_home(&home);
        self.poll_running(&home);
        save |= self.poll_check(ctx, settings);
        self.poll_install(ctx, &home);
        if self.d3d12_pending && !self.busy() {
            self.d3d12_pending = false;
            if let Some(action) = self
                .meta()
                .setup_actions
                .iter()
                .find(|a| a.args == ["get-d3d12"])
                && !ports::runtimes_ready(self.port, &home)
            {
                self.start_setup_action(&home, *action);
            }
        }
        self.poll_setup_action(ctx);
        save |= self.browse_poll(settings);
        save
    }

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

    fn read_home(&mut self, home: &Path) {
        let stale = self
            .last_read
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(1));
        if self.home_seen.as_deref() != Some(home) || (stale && self.run.is_none()) {
            self.installed = read_installed(self.meta().release, home);
            self.home_seen = Some(home.to_path_buf());
            self.last_read = Some(Instant::now());
        }
    }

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
            let cfg = self.meta().release;
            self.port_running = port_running_in(cfg, home, &all);
            self.other_running = any_other_runner_running(home, cfg.running_exe_names, &all);
        }
    }

    fn start_check(&mut self, manual: bool) {
        let cfg = self.meta().release;
        self.start_check_with(manual, move || check_latest(cfg));
    }

    fn start_check_with(
        &mut self,
        manual: bool,
        fetch: impl FnOnce() -> Result<PortRelease, ReleaseError> + Send + 'static,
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

    /// Whether an automatic update check should fire now.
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
                settings.set_port_last_check(self.port, crate::larp_update::unix_now());
                true
            }
            Ok(Err(error)) => {
                self.check_error = Some(calm_error(self.meta().release, &error));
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

    fn start_install(&mut self, settings: &Settings) -> bool {
        let Some(latest) = self.latest.clone() else {
            return false;
        };
        let cfg = self.meta().release;
        self.start_install_with(latest, settings.port_home_dir(self.port), move |release, home, progress| {
            install(cfg, release, home, &running_port_images(), progress)
        })
    }

    fn start_install_with(
        &mut self,
        release: PortRelease,
        home: PathBuf,
        work: impl FnOnce(&PortRelease, &Path, &Progress) -> Result<PortReport, ReleaseError>
        + Send
        + 'static,
    ) -> bool {
        if self.busy() || self.check.is_some() {
            return false;
        }
        let progress = Arc::new(Progress::default());
        let (tx, rx) = channel();
        let tag = release.tag.clone();
        {
            let progress = progress.clone();
            std::thread::spawn(move || {
                let _ = tx.send(work(&release, &home, &progress));
            });
        }
        self.result = None;
        self.run = Some(InstallRun { progress, rx, tag });
        true
    }

    fn poll_install(&mut self, ctx: &egui::Context, home: &Path) {
        let Some(run) = &self.run else {
            return;
        };
        match run.rx.try_recv() {
            Ok(result) => {
                let tag = run.tag.clone();
                let meta = self.meta();
                self.run = None;
                self.last_read = None;
                self.installed = read_installed(meta.release, home);
                self.result = Some(match result {
                    Ok(_) => {
                        if meta.requires_d3d12
                            && !ports::runtimes_ready(self.port, home)
                            && meta.setup_actions.iter().any(|a| a.args == ["get-d3d12"])
                        {
                            self.d3d12_pending = true;
                        }
                        Ok(format!("{} {tag} is installed.", meta.display_name))
                    }
                    Err(error) => Err(calm_error(meta.release, &error)),
                });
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
    }

    fn start_setup_action(&mut self, home: &Path, action: SetupAction) {
        if self.busy() {
            return;
        }
        self.setup_outcome = None;
        self.setup_run = Some(SetupRun {
            label: action.label,
            rx: ports::run_setup_action(self.port, home, &action),
            began: Instant::now(),
        });
    }

    fn poll_setup_action(&mut self, ctx: &egui::Context) {
        let Some(run) = &self.setup_run else {
            return;
        };
        match run.rx.try_recv() {
            Ok(outcome) => {
                self.setup_outcome = Some((run.label, outcome));
                self.setup_run = None;
                ctx.request_repaint();
            }
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(200));
            }
            Err(TryRecvError::Disconnected) => {
                self.setup_outcome = Some((
                    run.label,
                    RuntimesOutcome {
                        log: None,
                        exit_code: None,
                        error: Some("stopped unexpectedly".to_string()),
                    },
                ));
                self.setup_run = None;
            }
        }
    }

    fn start_browse(&mut self, folder: bool, settings: &Settings) {
        if self.browse.is_some() {
            return;
        }
        let start_dir = (!folder).then(|| settings.game_dir.clone()).flatten();
        self.browse = Some((folder, spawn_dialog(folder, start_dir)));
    }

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

    fn path_action(&mut self, action: PathAction, settings: &mut Settings) -> bool {
        match action {
            PathAction::BrowseGameDir => self.start_browse(true, settings),
            PathAction::BrowseGameExe => self.start_browse(false, settings),
            PathAction::ClearGameExe => {
                settings.game_exe = None;
                return true;
            }
            PathAction::BrowseLarpExe | PathAction::ClearLarpExe => {}
        }
        false
    }

    /// Why LAUNCH cannot proceed now, or `None` when ready.
    pub fn launch_blocker(
        &self,
        settings: &Settings,
        available: &Availability,
        child_running: bool,
    ) -> Option<String> {
        if let Err(why) = available {
            return Some(why.clone());
        }
        let meta = self.meta();
        let home = settings.port_home_dir(self.port);
        if !home.join(meta.exe_rel_path).is_file() {
            return Some(format!("{} is not installed.", meta.display_name));
        }
        if self.run.is_some() {
            return Some(format!("{} is being installed", meta.display_name));
        }
        if let Some(setup) = &self.setup_run {
            return Some(format!("{} is running", setup.label));
        }
        if !ports::runtimes_ready(self.port, &home) {
            return Some(format!(
                "{}'s Direct3D 12 runtime is missing: run Download Direct3D 12 Runtime first.",
                meta.display_name
            ));
        }
        if settings.resolved_game_exe().is_none() {
            return Some("No game executable selected.".to_string());
        }
        if child_running || self.port_running {
            return Some(format!("{} is already running", meta.display_name));
        }
        if self.other_running {
            return Some("Another game port is running: close the game first".to_string());
        }
        if self.launching.is_some() {
            return Some("A launch is starting".to_string());
        }
        None
    }

    fn do_launch(&mut self, settings: &mut Settings, skip_backup: bool) -> bool {
        let mut save = false;
        self.launch_error = None;
        self.backup_blocked = None;
        let meta = self.meta();
        let home = settings.port_home_dir(self.port);
        let running = self.port_running || self.other_running;
        save |= saves::ensure_merged(settings, running);

        let runner_id = identity(meta.release, &home);
        let mut backup = None;
        if !skip_backup {
            match saves::prepare_launch_in(
                settings,
                &runner_id,
                settings::shared_saves_dir().as_deref(),
                &settings::backups_dir(),
                &saves::local_stamp(),
            ) {
                Ok(saves::Prep::BackedUp(zip)) => backup = zip,
                Ok(saves::Prep::None) => {}
                Err(why) => {
                    self.backup_blocked = Some(why);
                    return save;
                }
            }
        }
        if backup.is_some() {
            settings.last_backup = Some(crate::larp_update::unix_now());
            save = true;
        }

        persist(settings);
        let started = match launch::port::spec(self.port, settings) {
            Ok(spec) => {
                let spawn = self.spawner;
                match spawn(self, &spec, meta.log_folder, settings.close_on_launch) {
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
            settings.last_runner = Some(runner_id);
            persist(settings);
            save = true;
        }
        save
    }

    fn update_available(&self) -> bool {
        self.latest
            .as_ref()
            .is_some_and(|latest| matches!(decide(self.installed.as_ref(), latest), PortAction::Update))
    }

    /// Draws the port page (`Launch | Setup | Settings` sub-tabs) inside `ui`.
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
            self.running_checked = None;
        }
        self.shown_at = Some(Instant::now());
        let available =
            emulators::availability(emulator_for(self.port), settings, adapters, !scanned);
        let vendor = emulators::effective_vendor(settings, adapters);
        if available.is_ok()
            && !cfg!(test)
            && self.wants_check(
                settings.port_last_check(self.port),
                crate::larp_update::unix_now(),
            )
        {
            self.start_check(false);
        }

        let meta = self.meta();
        let update_available = self.update_available();
        let sub_tabs = PortSubTab::tabs(update_available);
        egui::Panel::top((meta.log_folder, "sub-tabs"))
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
                style::segmented_nav(
                    ui,
                    format!("{}-sub-nav", meta.log_folder),
                    &mut self.sub,
                    &sub_tabs,
                    None,
                );
            });

        let page_frame = || {
            egui::Frame::new()
                .fill(style::BG)
                .inner_margin(egui::Margin::symmetric(style::WINDOW_MARGIN, 8))
        };

        match self.sub {
            PortSubTab::Launch => {
                egui::Panel::bottom((meta.log_folder, "launch-bar"))
                    .frame(
                        egui::Frame::new()
                            .fill(style::BAR)
                            .inner_margin(egui::Margin::symmetric(style::WINDOW_MARGIN, 12)),
                    )
                    .show_separator_line(false)
                    .show(ui, |ui| {
                        save |= self.bottom_panel(ui, settings, &available, update_available);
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
                let data_dir = settings.port_home_dir(self.port).join("data");
                let port_running = !cfg!(test) && (self.runner.is_running() || self.port_running);
                egui::CentralPanel::default()
                    .frame(page_frame())
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                port_game_settings_tab(
                                    ui,
                                    &mut self.ini_tab,
                                    &mut self.ini,
                                    settings.resolved_game_exe().as_deref(),
                                    &data_dir,
                                    meta.display_name,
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
        let meta = self.meta();
        let home = settings.port_home_dir(self.port);
        let exe_there = home.join(meta.exe_rel_path).is_file();
        let runtimes_ready = ports::runtimes_ready(self.port, &home);
        let port_data = home.join("data");
        let port_running = !cfg!(test) && (self.runner.is_running() || self.port_running);
        let nvidia = larp_ui::effective_nvidia(adapters, scanned);

        style::card_untitled(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(style::hero_title(ui, meta.display_name)).selectable(false));
                if let Some(installed) = &self.installed {
                    style::chip(ui, &installed.tag, Tone::Muted);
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
                    "Direct3D 12 runtime missing — open Setup to download it.".to_string(),
                    true,
                )
            } else if update_available {
                let latest = self
                    .latest
                    .as_ref()
                    .map(|r| r.tag.as_str())
                    .unwrap_or("latest");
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
            if available.is_ok()
                && let Some(note) = ports::vendor_note(self.port, vendor)
            {
                style::note(ui, note, Tone::Muted);
            }
        });

        let issues = settings.validate(adapters);
        style::card(ui, "Game", |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            if let Some(action) = game_path_rows(ui, settings, false) {
                save |= self.path_action(action, settings);
            }
            style::divider(ui);
            game_status(ui, settings, &issues);
            style::divider(ui);
            let shared = settings::shared_saves_dir();
            let running_any = !cfg!(test)
                && (self.runner.is_running() || self.port_running || self.other_running);
            save |= port_saves_controls(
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
                self.port.id(),
                meta.display_name,
                &port_data,
                port_running,
                vendor,
                nvidia,
                larp_ui::Part::Graphics,
            );
        });

        style::card(ui, "Memory", |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            save |= larp_ui::port_graphics_options(
                ui,
                settings,
                &mut self.ini,
                self.port.id(),
                meta.display_name,
                &port_data,
                port_running,
                vendor,
                nvidia,
                larp_ui::Part::Memory,
            );
        });

        let log_meta = format!("{} lines", self.log_view.len());
        style::collapsing_card(
            ui,
            (meta.log_folder, "log"),
            "Log",
            Some((log_meta.as_str(), style::MUTED)),
            false,
            None,
            |ui| {
                ui.checkbox(&mut self.autoscroll, "autoscroll");
                egui::ScrollArea::vertical()
                    .id_salt((meta.log_folder, "log-lines"))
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
        let meta = self.meta();
        let home = settings.port_home_dir(self.port);
        let exe_there = home.join(meta.exe_rel_path).is_file();

        style::card_untitled(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(style::hero_title(ui, meta.display_name)).selectable(false));
                if let Some(installed) = &self.installed {
                    style::chip(ui, &installed.tag, Tone::Muted);
                }
            });
            ui.add(
                egui::Label::new(
                    egui::RichText::new(meta.about)
                        .size(style::size::BODY)
                        .color(style::TEXT),
                )
                .wrap(),
            );
            if link(ui, meta.repo_label).clicked() {
                open_url(meta.repo_url);
            }
            if let Err(why) = available {
                style::banner(ui, Tone::Warn, why, None);
            } else if let Some(note) = ports::vendor_note(self.port, vendor) {
                style::note(ui, note, Tone::Muted);
            }
        });

        style::card(ui, "Install", |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            self.install_card(ui, settings, &home, exe_there);
        });

        style::card(ui, "Runtimes & setup", |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            self.runtimes_card(ui, &home, exe_there, vendor);
        });
    }

    fn install_card(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Settings,
        home: &Path,
        exe_there: bool,
    ) {
        let meta = self.meta();
        let checking = self.check.is_some();
        let installing = self.run.is_some();
        let (installed_text, installed_tone) = match &self.installed {
            Some(installed) => (installed.tag.clone(), Tone::Normal),
            None if exe_there => (
                format!("{} is there, its version is not known", meta.display_name),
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
                            ui.label(style::semibold(ui, latest.tag.clone(), style::size::BODY));
                            let date = latest.published.split('T').next().unwrap_or("");
                            let detail = if date.is_empty() {
                                format!("from {}", latest.source_label)
                            } else {
                                format!("{date} · from {}", latest.source_label)
                            };
                            style::note(ui, detail, Tone::Muted);
                        } else {
                            style::note(ui, "not checked yet", Tone::Muted);
                        }
                    });
                },
            );
        });
        if self.latest.as_ref().is_some_and(|r| !r.is_verified()) {
            style::note(
                ui,
                "No SHA-256 is listed on this mirror; download is verified by HTTPS and file size only.",
                Tone::Warn,
            );
        }
        if let Some(error) = &self.check_error {
            style::note(ui, error.clone(), Tone::Warn);
        }
        style::divider(ui);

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
            let action = self
                .latest
                .as_ref()
                .map(|latest| decide(self.installed.as_ref(), latest));
            match action {
                Some(PortAction::UpToDate) => {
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
                    let verified = self.latest.as_ref().is_some_and(PortRelease::is_verified);
                    let suffix = if verified { "" } else { " (unverified)" };
                    let label = match action {
                        PortAction::Install => format!("Install {} {tag}{suffix}", meta.display_name),
                        _ => format!("Update to {tag}{suffix}"),
                    };
                    let reason = if checking {
                        Some("Checking for the newest release")
                    } else if self.setup_run.is_some() {
                        Some("Wait until the setup action finishes")
                    } else if self.port_running {
                        Some("Close the game first")
                    } else {
                        None
                    };
                    if primary_install_button(ui, &label, reason) {
                        self.start_install(settings);
                    }
                }
                None if self.installed.is_none() => {
                    let reason = if checking {
                        "Checking for the newest release"
                    } else {
                        "The newest release is not known: use Check for updates"
                    };
                    let label = format!("Install {}", meta.display_name);
                    primary_install_button(ui, &label, Some(reason));
                }
                None => {}
            }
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

    fn runtimes_card(
        &mut self,
        ui: &mut egui::Ui,
        home: &Path,
        exe_there: bool,
        vendor: Option<GpuVendor>,
    ) {
        let meta = self.meta();
        let ready = ports::runtimes_ready(self.port, home);
        style::row(ui, "Direct3D 12", |ui| {
            if let Some(run) = &self.setup_run {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(14.0));
                    style::note(
                        ui,
                        format!("Running {}… {}s", run.label, run.began.elapsed().as_secs()),
                        Tone::Muted,
                    );
                });
            } else if !meta.requires_d3d12 {
                let has_agility = ports::exe_dir(self.port, home)
                    .join("D3D12")
                    .join("D3D12Core.dll")
                    .is_file();
                let msg = if has_agility {
                    "Ready (Agility SDK + bundled shaders)"
                } else {
                    "Ready (bundled shaders; Windows D3D12 runtime)"
                };
                style::status_row(ui, Tone::Good, msg, None);
            } else if ready {
                style::status_row(ui, Tone::Good, "Ready (D3D12\\D3D12Core.dll)", None);
            } else {
                style::status_row(
                    ui,
                    Tone::Warn,
                    "Missing D3D12\\D3D12Core.dll",
                    None,
                );
            }
        });

        let companions = detected_companions(self.port, home);
        if !companions.is_empty() {
            style::note(
                ui,
                format!("Detected alongside binary: {}", companions.join(", ")),
                Tone::Muted,
            );
        }

        let actions: Vec<SetupAction> = meta
            .setup_actions
            .iter()
            .copied()
            .filter(|action| !action.nvidia_only || !matches!(vendor, Some(GpuVendor::Amd | GpuVendor::Intel)))
            .collect();
        if !actions.is_empty() {
            ui.horizontal_wrapped(|ui| {
                for action in actions {
                    let reason = if !exe_there {
                        Some("Install the port first")
                    } else if self.run.is_some() {
                        Some("Wait until the install finishes")
                    } else if self.setup_run.is_some() {
                        Some("Another setup command is running")
                    } else if self.port_running {
                        Some("Close the game first")
                    } else if action.nvidia_only && vendor.is_none() {
                        Some("Waiting for GPU detection")
                    } else {
                        None
                    };
                    if gated_button(ui, ButtonKind::Secondary, action.label, true, reason) {
                        self.start_setup_action(home, action);
                    }
                }
            });
        }

        if let Some((label, outcome)) = &self.setup_outcome {
            let (tone, text) = setup_note(label, outcome);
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

    fn bottom_panel(
        &mut self,
        ui: &mut egui::Ui,
        settings: &mut Settings,
        available: &Availability,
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
        let blocker = self.launch_blocker(settings, available, running);
        let enabled = blocker.is_none();
        let animate = {
            let viewport = ui.ctx().input(|i| i.viewport().clone());
            style::play_animates(
                viewport.focused,
                viewport.minimized,
                running || self.port_running || self.other_running,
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
    use crate::port_release::write_marker;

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

    fn fixture() -> (tempfile::TempDir, Settings) {
        let dir = tempfile::tempdir().expect("temp");
        let game = dir.path().join("game");
        std::fs::create_dir_all(&game).expect("game");
        std::fs::write(game.join("game_scarlett_master.exe"), b"MZ").expect("exe");
        std::fs::write(
            game.join("MicrosoftGame.Config"),
            r#"<Game><TitleId>7952987A</TitleId></Game>"#,
        )
        .expect("config");
        let settings = Settings {
            game_dir: Some(game),
            darner_home: Some(dir.path().join("darner")),
            larp_amd_home: Some(dir.path().join("larp-amd")),
            minixs_home: Some(dir.path().join("minixs")),
            saves_merge_checked: true,
            ..Default::default()
        };
        (dir, settings)
    }

    fn install_port(settings: &Settings, port: PortId, tag: &str, with_d3d12: bool) {
        let meta = ports::spec(port);
        let home = settings.port_home_dir(port);
        let exe = home.join(meta.exe_rel_path);
        std::fs::create_dir_all(exe.parent().expect("parent")).expect("dir");
        std::fs::write(&exe, b"MZ").expect("exe");
        if with_d3d12 {
            let d3d12 = exe.parent().expect("parent").join("D3D12");
            std::fs::create_dir_all(&d3d12).expect("d3d12");
            std::fs::write(d3d12.join("D3D12Core.dll"), b"MZ").expect("dll");
        }
        write_marker(
            meta.release,
            &home,
            &PortInstalled {
                tag: tag.to_string(),
                sha256: "a".repeat(64),
                installed_at: 1_800_000_000,
                published: String::new(),
            },
        )
        .expect("marker");
    }

    fn drawn(page: &mut PortPage, settings: &mut Settings, adapters: &[AdapterInfo]) -> String {
        fn collect(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(text) => out.push(text.galley.text().to_string()),
                egui::epaint::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, out)),
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        let mut out = egui::FullOutput::default();
        for _ in 0..3 {
            out = ctx.run_ui(egui::RawInput::default(), |ui| {
                page.show(ui, settings, adapters, true);
            });
            out.textures_delta.clear();
        }
        let mut lines = Vec::new();
        for c in &out.shapes {
            collect(&c.shape, &mut lines);
        }
        lines.join("\n")
    }

    #[test]
    fn port_page_draws_launch_options_saves_and_settings_sub_tab_for_each_port() {
        let (_dir, mut settings) = fixture();
        let nv = [card("NVIDIA GeForce RTX 4080", 0x10DE)];
        let amd = [card("AMD Radeon RX 9070 XT", 0x1002)];

        for (port, with_d3d12, adapters) in [
            (PortId::Darner, false, &nv[..]),
            (PortId::LarpAmd, true, &amd[..]),
            (PortId::MiniXs, true, &amd[..]),
        ] {
            install_port(&settings, port, "v1.2.3", with_d3d12);
            let data = settings
                .port_home_dir(port)
                .join("data")
                .join("7952987A");
            std::fs::create_dir_all(&data).expect("ini dir");
            std::fs::write(
                data.join("settings.ini"),
                "[picture]\n; Frame rate\n; Values: default, 60. LARP_FRAME_RATE wins over it.\nframe_rate = 60\n",
            )
            .expect("ini");

            let mut page = PortPage::new(port);
            page.read_home(&settings.port_home_dir(port));
            assert_eq!(page.launch_blocker(&settings, &Ok(()), false), None);

            let launch_text = drawn(&mut page, &mut settings, adapters);
            assert!(
                launch_text.contains(ports::spec(port).display_name),
                "{launch_text}"
            );
            assert!(launch_text.contains("GRAPHICS"), "{launch_text}");
            assert!(launch_text.contains("MEMORY"), "{launch_text}");
            assert!(launch_text.contains("Display"), "{launch_text}");
            assert!(launch_text.contains("FPS cap"), "{launch_text}");
            assert!(launch_text.contains("Upscaler"), "{launch_text}");
            assert!(launch_text.contains("Live saves"), "{launch_text}");

            page.sub = PortSubTab::Setup;
            let setup_text = drawn(&mut page, &mut settings, adapters);
            assert!(setup_text.contains(ports::spec(port).about), "{setup_text}");
            assert!(setup_text.contains("INSTALL"), "{setup_text}");
            assert!(setup_text.contains("RUNTIMES & SETUP"), "{setup_text}");

            page.sub = PortSubTab::Settings;
            let settings_text = drawn(&mut page, &mut settings, adapters);
            assert!(
                settings_text.contains("Frame rate"),
                "{port:?}: {settings_text}"
            );
            assert!(settings_text.contains("Reset to defaults"));
        }
    }

    #[test]
    fn open_setup_button_switches_sub_tab_and_bottom_bar_shows_update_hint() {
        let (_dir, mut settings) = fixture();
        let nv = [card("NVIDIA GeForce RTX 4080", 0x10DE)];
        let mut page = PortPage::new(PortId::Darner);
        install_port(&settings, PortId::Darner, "v1.0.0", false);
        page.read_home(&settings.port_home_dir(PortId::Darner));
        page.latest = Some(PortRelease {
            tag: "v1.1.0".into(),
            published: "2026-12-12T00:00:00Z".into(),
            asset_name: "darner.exe".into(),
            download_url: "https://example.invalid/darner.exe".into(),
            download_size: 100,
            sha256: "a".repeat(64),
            source_label: "GTA HUB",
            source_is_github: false,
        });

        let ctx = egui::Context::default();
        let mut out = egui::FullOutput::default();
        for _ in 0..2 {
            out = ctx.run_ui(egui::RawInput::default(), |ui| {
                page.show(ui, &mut settings, &nv, true);
            });
            out.textures_delta.clear();
        }
        let mut open_rect = None;
        fn find_rect(
            shape: &egui::epaint::Shape,
            needle: &str,
            out: &mut Option<egui::Rect>,
        ) {
            match shape {
                egui::epaint::Shape::Text(t) if t.galley.text() == needle => {
                    *out = Some(t.galley.rect.translate(t.pos.to_vec2()));
                }
                egui::epaint::Shape::Vec(v) => v.iter().for_each(|s| find_rect(s, needle, out)),
                _ => {}
            }
        }
        for c in &out.shapes {
            find_rect(&c.shape, "Open Setup", &mut open_rect);
        }
        let pos = open_rect.expect("Open Setup button").center();
        let click = egui::RawInput {
            events: vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ],
            ..Default::default()
        };
        let _ = ctx.run_ui(click, |ui| {
            page.show(ui, &mut settings, &nv, true);
        });
        assert_eq!(page.sub, PortSubTab::Setup);
    }

    #[test]
    fn port_page_enforces_d3d12_for_minixs_and_blocks_concurrent_ports() {
        let (_dir, settings) = fixture();
        install_port(&settings, PortId::MiniXs, "v2.2.0-rc.2", false);
        let mut page = PortPage::new(PortId::MiniXs);
        page.read_home(&settings.port_home_dir(PortId::MiniXs));
        let blocker = page.launch_blocker(&settings, &Ok(()), false);
        assert!(
            blocker
                .as_deref()
                .is_some_and(|s| s.contains("Direct3D 12 runtime is missing")),
            "{blocker:?}"
        );

        install_port(&settings, PortId::MiniXs, "v2.2.0-rc.2", true);
        page.other_running = true;
        let other = page.launch_blocker(&settings, &Ok(()), false);
        assert_eq!(
            other.as_deref(),
            Some("Another game port is running: close the game first")
        );
    }

    #[test]
    fn unverified_release_shows_warning_and_unverified_button_label() {
        let (_dir, mut settings) = fixture();
        let amd = [card("AMD Radeon RX 9070 XT", 0x1002)];
        let mut page = PortPage::new(PortId::LarpAmd);
        page.sub = PortSubTab::Setup;
        page.latest = Some(PortRelease {
            tag: "amd-4.7.4".into(),
            published: "2026-12-15T00:00:00Z".into(),
            asset_name: "larp-amd-4.7.4.zip".into(),
            download_url: "https://git.gtahub.st/larp-amd-4.7.4.zip".into(),
            download_size: 100,
            sha256: String::new(),
            source_label: "GTA HUB",
            source_is_github: false,
        });

        let unverified_text = drawn(&mut page, &mut settings, &amd);
        assert!(unverified_text.contains("No SHA-256"), "{unverified_text}");
        assert!(
            unverified_text.contains("Install larp-amd amd-4.7.4 (unverified)"),
            "{unverified_text}"
        );

        page.latest.as_mut().expect("latest").sha256 = "a".repeat(64);
        let verified_text = drawn(&mut page, &mut settings, &amd);
        assert!(!verified_text.contains("No SHA-256"), "{verified_text}");
        assert!(
            !verified_text.contains("(unverified)"),
            "{verified_text}"
        );
        assert!(
            verified_text.contains("Install larp-amd amd-4.7.4"),
            "{verified_text}"
        );
    }
}
