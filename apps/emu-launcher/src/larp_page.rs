//! larp's page: three sub-tabs, Launch, Setup and Settings. Launch holds the
//! game and graphics settings in a scrolling area and, pinned at the bottom of
//! the window, the status line and the LAUNCH button; Setup is
//! [`crate::larp_setup_tab`]; Settings is [`crate::settings::larp_settings_tab`].

use std::path::PathBuf;

use eframe::egui;

use crate::gpu::AdapterInfo;
use crate::larp_nv_profile::{
    self as nv_profile, Button, Decision, LaunchGate, Press, Progress, Step,
};
use crate::larp_setup_tab::{self, SetupState};
use crate::launch::{self, larp::Preflight};
use crate::saves;
use crate::settings::larp_flags_tab::{self, FlagsState};
use crate::settings::larp_ini::IniSession;
use crate::settings::larp_settings_tab::{self, TabState};
use crate::settings::larp_ui::{self, PathAction};
use crate::settings::{self, Issue, Settings, Severity};
use crate::style::{self, Tone};

/// larp's sub-tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SubTab {
    /// The game, the graphics options and the launch.
    #[default]
    Launch,
    /// Where larp's source is, updates and the build.
    Setup,
    /// Every option of larp's settings.ini.
    Settings,
}

impl SubTab {
    pub const ALL: [SubTab; 3] = [SubTab::Launch, SubTab::Setup, SubTab::Settings];

    /// The tab's label; Setup says so while a larp update is waiting.
    pub fn label(self, update_available: bool) -> &'static str {
        match self {
            SubTab::Launch => "Launch",
            SubTab::Setup if update_available => "Setup (update)",
            SubTab::Setup => "Setup",
            SubTab::Settings => "Settings",
        }
    }
}

/// The Settings sub-tab's two inner tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    /// larp's own settings.ini.
    #[default]
    Game,
    /// larp's `LARP_*` switches.
    Flags,
}

impl SettingsTab {
    pub const ALL: [SettingsTab; 2] = [SettingsTab::Game, SettingsTab::Flags];

    /// The inner tab's label.
    pub fn label(self) -> &'static str {
        match self {
            SettingsTab::Game => "Game settings",
            SettingsTab::Flags => "Flags",
        }
    }
}

/// larp's one-time NVIDIA question in front of the first launch (and the
/// waiting, working and failed states of it). Returns the button pressed.
fn nv_modal(ctx: &egui::Context, gate: &LaunchGate, mb: u32) -> Option<Button> {
    let mut pressed = None;
    style::modal(ctx, egui::Id::unique("larp-nv-profile"), |ui| {
        match &gate.step {
            Step::Waiting { .. } => {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new());
                    ui.label("Checking the NVIDIA driver profile…");
                });
            }
            Step::Asking => {
                style::modal_title(ui, "One-time NVIDIA setup");
                ui.add(egui::Label::new(nv_profile::ask_body(mb)).wrap());
                style::modal_buttons(ui, |ui| {
                    if style::primary_button(ui, "Set up now").clicked() {
                        pressed = Some(Button::SetUpNow);
                    }
                    if style::secondary_button(ui, "Not now").clicked() {
                        pressed = Some(Button::NotNow);
                    }
                    if style::secondary_button(ui, "Don't ask again").clicked() {
                        pressed = Some(Button::DontAskAgain);
                    }
                });
            }
            Step::Setting => {
                style::modal_title(ui, "One-time NVIDIA setup");
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new());
                    ui.label(format!(
                        "Setting the shader heap to {mb} MiB — waiting for Windows permission…"
                    ));
                });
            }
            Step::Failed(message) => {
                style::modal_title(ui, "One-time NVIDIA setup");
                ui.add(egui::Label::new(message.clone()).wrap());
                style::modal_buttons(ui, |ui| {
                    if style::primary_button(ui, "Launch anyway").clicked() {
                        pressed = Some(Button::LaunchAnyway);
                    }
                    if style::secondary_button(ui, "Cancel").clicked() {
                        pressed = Some(Button::Cancel);
                    }
                });
            }
        }
    });
    pressed
}

/// The note on the Launch tab for a keyboard without arrow keys, which cannot
/// move through larp's in-game menu.
pub const NO_ARROW_KEYS_NOTE: &str =
    "No arrow keys for the in-game menu (F10)? Every option it has is in Settings → Game settings.";

/// The button under that note.
pub const OPEN_GAME_SETTINGS: &str = "Open Game settings";

/// The line while a source build's runtime is being copied.
pub const RUNTIME_COPYING: &str = "Copying D3D12, FSR and DLSS from the installed larp…";

/// The line once it is done.
pub fn runtime_copied_text(count: usize) -> String {
    format!("Copied {count} runtime files from the installed larp")
}

/// Which settings field a running dialog's result goes to.
#[derive(Debug, Clone, Copy, PartialEq)]
enum BrowseTarget {
    /// The game folder (`game_dir`, clearing the direct override).
    GameDir,
    /// A direct game executable (`game_exe`).
    GameExe,
    /// The larp runtime (`larp_exe`).
    LarpExe,
}

/// Spawns the folder dialog (`folder`) or the .exe dialog on a thread of its
/// own (a fresh thread has a fresh COM apartment; the event loop's thread has
/// shown itself unwilling), starting in `start_dir` when given. The result
/// comes back on the channel (`None`: cancelled). The VODKA page's game rows
/// use it too.
pub(crate) fn spawn_dialog(
    folder: bool,
    start_dir: Option<PathBuf>,
) -> std::sync::mpsc::Receiver<Option<PathBuf>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let _handle = std::thread::Builder::new()
        .name("emu-browse".into())
        .spawn(move || {
            let mut dialog = rfd::FileDialog::new();
            if let Some(dir) = start_dir {
                dialog = dialog.set_directory(dir);
            }
            let picked = if folder {
                dialog.pick_folder()
            } else {
                dialog.add_filter("Game executable", &["exe"]).pick_file()
            };
            let _ = tx.send(picked);
        });
    rx
}

/// What the launcher keeps for larp: the sub-tab, the running launch, its
/// log, the settings.ini session and the Setup state.
pub struct LarpPage {
    pub sub: SubTab,
    runner: launch::Runner,
    /// A close-on-launch launch inside its survival window: the window
    /// stays open until it has either ended (and is explained) or run long
    /// enough to be left alone.
    launching: Option<launch::Launched>,
    /// The log as rendered: everything taken from the runner, newest last.
    log_view: Vec<String>,
    autoscroll: bool,
    /// Why the last Launch click did not start anything.
    launch_error: Option<String>,
    /// The folder/exe dialog running on its own thread (its result).
    browse: Option<std::sync::mpsc::Receiver<Option<PathBuf>>>,
    browse_target: BrowseTarget,
    /// larp's own settings file (settings.ini) behind the Graphics rows and
    /// the Settings sub-tab.
    ini: IniSession,
    /// The Settings sub-tab's own widgets.
    tabs: TabState,
    /// The inner tab of the Settings sub-tab showing.
    pub settings_tab: SettingsTab,
    /// The Flags page's own state.
    pub flags: FlagsState,
    /// The Saves row's last message: a backup made, or why it was not.
    saves_msg: Option<(Tone, String)>,
    /// A launch held back because the saves could not be backed up before
    /// switching runner: why. "Launch anyway" goes on without the backup.
    backup_blocked: Option<String>,
    /// larp's one-time NVIDIA driver question in front of a launch, while it
    /// is up (the launch goes on or is dropped from it).
    nv_gate: Option<LaunchGate>,
    /// The larp.exe a source build's runtime was last borrowed for.
    runtime_checked: Option<Option<PathBuf>>,
    /// The copy of the runtime for a source build, on its own thread: its
    /// result (the files copied, or why not).
    runtime_rx: Option<std::sync::mpsc::Receiver<Result<usize, String>>>,
    /// The line about that copy, and when it was done (it fades).
    runtime_note: Option<(String, Option<std::time::Instant>)>,
    /// When the one-time merge of saves was last tried (it waits for larp to
    /// close).
    merge_polled: Option<std::time::Instant>,
    /// The one-time saves note is up in this session: it counts as seen once
    /// drawn (so it is not shown at later starts), and stays until OK.
    saves_note_open: bool,
    /// Standalone-port save discovery and import state.
    standalone: larp_ui::StandaloneImportState,
    /// The Setup sub-tab: larp's clone, update checks and the build.
    pub setup: SetupState,
}

impl Default for LarpPage {
    fn default() -> Self {
        LarpPage::new()
    }
}

/// Writes the settings back; a failed write is not fatal, the run goes on
/// with what is in memory.
fn persist(settings: &Settings) {
    if let Err(err) = settings.save() {
        eprintln!("emu launcher: saving the settings failed: {err:#}");
    }
}

impl LarpPage {
    pub fn new() -> LarpPage {
        LarpPage {
            sub: SubTab::Launch,
            runner: launch::Runner::new(),
            launching: None,
            log_view: Vec::new(),
            autoscroll: true,
            launch_error: None,
            browse: None,
            browse_target: BrowseTarget::GameDir,
            ini: IniSession::new(),
            tabs: TabState::default(),
            settings_tab: SettingsTab::default(),
            flags: FlagsState::default(),
            saves_msg: None,
            backup_blocked: None,
            nv_gate: None,
            runtime_checked: None,
            runtime_rx: None,
            runtime_note: None,
            merge_polled: None,
            saves_note_open: false,
            standalone: larp_ui::StandaloneImportState::default(),
            setup: SetupState::default(),
        }
    }

    /// Closing the window while larp is being built stops the build (its
    /// whole process tree), so no cargo is left running behind it.
    pub fn on_exit(&mut self) {
        self.setup.cancel_run();
    }

    /// A launch is running, or starting (the update pop-up waits for it).
    pub fn launch_active(&mut self) -> bool {
        self.runner.is_running() || self.launching.is_some()
    }

    /// Whether the Setup tab is marked with an update.
    pub fn update_available(&self, settings: &Settings) -> bool {
        self.setup.badge(settings).is_some()
    }

    /// Tells the Setup state which GPU the launch would use (the automatic
    /// build choice follows it) and whether the scan is done.
    fn note_gpu(&mut self, settings: &Settings, adapters: &[AdapterInfo], scanned: bool) {
        let card = if scanned {
            settings::active_adapter(settings, adapters)
        } else {
            None
        };
        let install = &mut self.setup.install;
        install.scanned = scanned;
        install.vendor = card.map(|card| settings::GpuVendor::from_vendor_id(card.vendor_id));
        install.gpu_name = card.map(|card| card.name.clone());
        install.vram_bytes = card.map(|card| card.dedicated_vram_bytes);
    }

    /// Once a frame, whichever sub-tab shows: advances the launch (exit,
    /// new log lines, the survival window) and the Setup state's background
    /// work, and collects a finished dialog. Returns whether the settings
    /// have to be saved.
    pub fn tick(&mut self, ctx: &egui::Context, settings: &mut Settings) -> bool {
        let mut save = false;
        self.runner_poll(ctx);
        self.launch_poll(ctx);
        // Saves: an earlier package install's newer saves are merged into the
        // shared folder once, when no larp.exe runs (looked at every 2 s).
        if !settings.saves_merge_checked
            && self
                .merge_polled
                .is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(2))
        {
            self.merge_polled = Some(std::time::Instant::now());
            let running = !crate::settings::larp_ini::running_larp_images().is_empty();
            save |= saves::ensure_merged(settings, running);
        }
        // A source build borrows D3D12, FSR and DLSS from the installed
        // package, once for each larp.exe.
        // (Up to 200 MB: on a thread, the Checks follow its end.)
        let exe = settings.resolved_larp_exe();
        if self.runtime_rx.is_none() && self.runtime_checked.as_ref() != Some(&exe) {
            self.runtime_checked = Some(exe);
            if let Some((bin, release_dir)) = launch::larp::borrow_plan(settings) {
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    let result = crate::larp_update::copy_missing_runtime(&bin, &release_dir)
                        .map(|copied| copied.len())
                        .map_err(|error| error.to_string());
                    let _ = tx.send(result);
                });
                self.runtime_rx = Some(rx);
                self.runtime_note = Some((RUNTIME_COPYING.to_string(), None));
            }
        }
        if let Some(rx) = &self.runtime_rx {
            match rx.try_recv() {
                Ok(result) => {
                    self.runtime_rx = None;
                    self.runtime_note = match result {
                        Ok(0) => None,
                        Ok(count) => {
                            Some((runtime_copied_text(count), Some(std::time::Instant::now())))
                        }
                        Err(why) => Some((
                            format!("Could not copy the runtime from the installed larp: {why}"),
                            Some(std::time::Instant::now()),
                        )),
                    };
                    // The Checks look at the files again on the next frame.
                    ctx.request_repaint();
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(200));
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.runtime_rx = None,
            }
        }
        if let Some((_, Some(done))) = &self.runtime_note
            && done.elapsed() >= std::time::Duration::from_secs(15)
        {
            self.runtime_note = None;
        }
        let larp_repo = settings.resolved_larp_repo();
        save |= self.setup.tick(
            ctx,
            larp_repo,
            settings,
            larp_setup_tab::Clock::now(),
            &crate::settings::larp_ini::running_larp_images,
        );
        save |= self.browse_poll(settings);
        save
    }

    /// Advances the launch: notices an exit and takes the new log lines (it
    /// keeps repaints going while running).
    fn runner_poll(&mut self, ctx: &egui::Context) {
        let running = self.runner.is_running();
        self.log_view.extend(self.runner.take_new_lines());
        if self.log_view.len() > 2000 {
            let drop = self.log_view.len() - 2000;
            self.log_view.drain(..drop);
        }
        if running {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }

    /// Follows a close-on-launch launch through its survival window. It
    /// ended inside the window: the window stays open, says why and shows
    /// the log's last lines. Still running after it: the child is let go of
    /// (never killed) and the window closes.
    fn launch_poll(&mut self, ctx: &egui::Context) {
        let Some(launched) = self.launching.as_mut() else {
            return;
        };
        match launched.outcome(launch::SURVIVAL_WINDOW) {
            launch::LaunchOutcome::Pending => {
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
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

    /// Collects the dialog running on its own thread, when done. The result
    /// goes to the field its Browse button asked for. Returns whether the
    /// settings changed.
    fn browse_poll(&mut self, settings: &mut Settings) -> bool {
        let Some(rx) = &self.browse else {
            return false;
        };
        let target = self.browse_target;
        match rx.try_recv() {
            Ok(Some(picked)) => {
                match target {
                    // A new folder drops an explicit exe from elsewhere; one
                    // inside it stays.
                    BrowseTarget::GameDir if picked.is_dir() => settings.set_game_dir(picked),
                    // An explicit exe wins over the folder's own; the folder
                    // stays (it is what Auto falls back to).
                    BrowseTarget::GameExe if picked.is_file() => {
                        settings.game_exe = Some(picked);
                    }
                    // A package's larp.exe (or its folder) also becomes the
                    // install folder, so Setup updates that copy in place.
                    BrowseTarget::LarpExe => {
                        if let Err(why) = crate::larp_location::apply_browsed(settings, &picked) {
                            self.launch_error = Some(why);
                        }
                    }
                    _ => {}
                }
                self.browse = None;
                true
            }
            Ok(None) => {
                self.browse = None;
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.browse = None;
                false
            }
        }
    }

    /// Spawns the folder or .exe dialog on a thread of its own (a fresh
    /// thread has a fresh COM apartment; the event loop's thread has shown
    /// itself unwilling).
    fn start_browse(&mut self, target: BrowseTarget, settings: &Settings) {
        if self.browse.is_some() {
            return;
        }
        let folder = target == BrowseTarget::GameDir;
        // The game exe dialog starts in the game folder, where it lives.
        let start_dir = (target == BrowseTarget::GameExe)
            .then(|| settings.game_dir.clone())
            .flatten();
        self.browse_target = target;
        self.browse = Some(spawn_dialog(folder, start_dir));
    }

    /// Draws the page: the sub-tab bar, then the sub-tab's content (Launch
    /// also pins its bottom panel). `adapters` are the detected GPUs and
    /// `scanned` whether the scan is done. Returns whether the settings have
    /// to be saved.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        settings: &mut Settings,
        adapters: &[AdapterInfo],
        scanned: bool,
    ) -> bool {
        let mut save = false;
        self.note_gpu(settings, adapters, scanned);
        save |= self.nv_gate_frame(ui.ctx(), settings);
        egui::Panel::top("larp-sub-tabs")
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
                let update = self.update_available(settings);
                let options: Vec<(SubTab, &str)> = SubTab::ALL
                    .iter()
                    .map(|sub| (*sub, sub.label(update)))
                    .collect();
                style::segmented_nav(
                    ui,
                    "larp-sub-nav",
                    &mut self.sub,
                    &options,
                    update.then_some(SubTab::Setup),
                );
            });
        let page_frame = || {
            egui::Frame::new()
                .fill(style::BG)
                .inner_margin(egui::Margin::symmetric(style::WINDOW_MARGIN, 8))
        };
        match self.sub {
            SubTab::Launch => {
                let pre = launch::larp::preflight(settings, adapters);
                egui::Panel::bottom("larp-launch-bar")
                    .frame(
                        egui::Frame::new()
                            .fill(style::BAR)
                            .inner_margin(egui::Margin::symmetric(style::WINDOW_MARGIN, 12)),
                    )
                    .show_separator_line(false)
                    .show(ui, |ui| {
                        save |= self.bottom_panel(ui, settings, &pre);
                    });
                egui::CentralPanel::default()
                    .frame(page_frame())
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                save |= self.launch_content(ui, settings, adapters, scanned, &pre);
                            });
                    });
            }
            SubTab::Setup => {
                egui::CentralPanel::default()
                    .frame(page_frame())
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                save |= larp_setup_tab::setup_tab(
                                    ui,
                                    &mut self.setup,
                                    settings,
                                    crate::larp_update::unix_now(),
                                    false,
                                );
                            });
                    });
            }
            SubTab::Settings => {
                egui::CentralPanel::default()
                    .frame(page_frame())
                    .show(ui, |ui| {
                        let options: Vec<(SettingsTab, &str)> = SettingsTab::ALL
                            .iter()
                            .map(|tab| (*tab, tab.label()))
                            .collect();
                        style::segmented(
                            ui,
                            "settings-inner-tabs",
                            &mut self.settings_tab,
                            &options,
                        );
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| match self.settings_tab {
                                SettingsTab::Game => {
                                    let child_running = self.runner.is_running();
                                    save |= larp_settings_tab::game_settings_tab(
                                        ui,
                                        &mut self.tabs,
                                        settings,
                                        &mut self.ini,
                                        child_running,
                                        false,
                                    );
                                }
                                SettingsTab::Flags => {
                                    let ini = self.ini.ini().cloned();
                                    let out = larp_flags_tab::flags_tab(
                                        ui,
                                        &mut self.flags,
                                        settings,
                                        ini.as_ref(),
                                    );
                                    save |= out.save;
                                    // "Open" on a flag that is a Game setting: show
                                    // that option on the Game settings tab.
                                    if let Some(label) = out.open_game_setting {
                                        self.tabs.filter = label;
                                        self.settings_tab = SettingsTab::Game;
                                    }
                                }
                            });
                    });
            }
        }
        save
    }

    /// What a click in the larp path rows asks for: a dialog, or forgetting
    /// an explicit choice ("Auto"). Returns whether the settings changed.
    fn path_action(&mut self, action: PathAction, settings: &mut Settings) -> bool {
        match action {
            PathAction::BrowseGameDir => self.start_browse(BrowseTarget::GameDir, settings),
            PathAction::BrowseGameExe => self.start_browse(BrowseTarget::GameExe, settings),
            PathAction::BrowseLarpExe => self.start_browse(BrowseTarget::LarpExe, settings),
            PathAction::ClearGameExe => {
                settings.game_exe = None;
                return true;
            }
            PathAction::ClearLarpExe => {
                settings.larp_exe = None;
                return true;
            }
        }
        false
    }

    /// The Launch sub-tab's scrolling content: the hero card, then the Game,
    /// Graphics, Memory and Checks cards and the Log.
    fn launch_content(
        &mut self,
        ui: &mut egui::Ui,
        settings: &mut Settings,
        adapters: &[AdapterInfo],
        scanned: bool,
        pre: &Preflight,
    ) -> bool {
        let mut save = false;
        let issues = settings.validate(adapters);
        // `None` while the GPUs are still being detected.
        let nvidia = scanned.then(|| settings::has_nvidia_adapter(adapters));
        // The card the launch uses: nothing vendor-specific while scanning.
        let card = if scanned {
            settings::active_adapter(settings, adapters)
        } else {
            None
        };
        let vendor = card.map(|card| settings::GpuVendor::from_vendor_id(card.vendor_id));
        let child_running = self.runner.is_running();

        // The hero: the name, the installed version and one line of status.
        style::card_untitled(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(style::hero_title(ui, "larp")).selectable(false));
                if let Some(installed) = &self.setup.install.installed {
                    style::chip(
                        ui,
                        &format!("{} · {}", installed.tag, installed.build.label()),
                        Tone::Muted,
                    );
                }
            });
            let (tone, text) = hero_status(pre);
            style::status_row(ui, tone, &text, None);
        });

        // Notes: the flags the user set, the runtime copy of a source build.
        let mut notes: Vec<String> = Vec::new();
        if let Some(note) = crate::larp_flags::launch_note(settings, self.ini.ini()) {
            notes.push(note);
        }
        if let Some((text, _)) = &self.runtime_note {
            notes.push(text.clone());
        }
        for note in &notes {
            style::banner(ui, Tone::Muted, note, None);
            ui.add_space(4.0);
        }

        style::card(ui, "Game", |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            if let Some(action) = larp_ui::path_rows(ui, settings, false) {
                save |= self.path_action(action, settings);
            }
            style::divider(ui);
            game_status(ui, settings, &issues);
            style::divider(ui);
            save |= self.saves_row(ui, settings);
        });

        let mut open_game_settings = false;
        style::card(ui, &larp_ui::graphics_heading(card), |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            save |= larp_ui::graphics_options(
                ui,
                settings,
                &mut self.ini,
                child_running,
                vendor,
                nvidia,
                larp_ui::Part::Graphics,
            );
            // Every option of the in-game menu is on the Settings tab too, for
            // a keyboard that cannot move through the menu.
            style::divider(ui);
            style::note(ui, NO_ARROW_KEYS_NOTE, Tone::Muted);
            if style::small_button(ui, OPEN_GAME_SETTINGS).clicked() {
                open_game_settings = true;
            }
        });
        if open_game_settings {
            self.sub = SubTab::Settings;
            self.settings_tab = SettingsTab::Game;
        }

        style::card(ui, "Memory", |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            save |= larp_ui::graphics_options(
                ui,
                settings,
                &mut self.ini,
                child_running,
                vendor,
                nvidia,
                larp_ui::Part::Memory,
            );
        });

        // Checks: one row when everything holds (open it to see them), the
        // whole list when something does not.
        let summary = checks_summary(pre);
        let check_rows = |ui: &mut egui::Ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            for (holds, text) in &pre.lines {
                check_line(ui, *holds, text, Tone::Normal);
            }
        };
        if let Some(meta) = summary {
            style::collapsing_card(
                ui,
                "larp-checks",
                "Checks",
                Some((meta.as_str(), style::GOOD)),
                false,
                None,
                check_rows,
            );
        } else {
            style::card(ui, "Checks", check_rows);
        }

        let lines = self.log_view.len();
        let meta = format!("{lines} lines");
        style::collapsing_card(
            ui,
            "larp-log",
            "Log",
            Some((meta.as_str(), style::MUTED)),
            false,
            None,
            |ui| {
                ui.checkbox(&mut self.autoscroll, "autoscroll");
                egui::ScrollArea::vertical()
                    .id_salt("larp-log-lines")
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

    /// The pinned bottom bar: on the left the status text, the
    /// close-on-launch option and the notes; on the right LAUNCH (and Stop).
    /// Returns whether the settings changed.
    fn bottom_panel(
        &mut self,
        ui: &mut egui::Ui,
        settings: &mut Settings,
        pre: &Preflight,
    ) -> bool {
        let mut save = false;
        let building = self.setup.building();
        let blocked = larp_setup_tab::launch_blocked_note(building);
        let running = self.runner.is_running();
        let starting = self
            .launching
            .as_ref()
            .map(|launched| launched.began().elapsed().as_secs());
        // Things to say before anything else.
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
        let enabled = pre.ok
            && !running
            && self.launching.is_none()
            && blocked.is_none()
            && self.nv_gate.is_none();
        let reason: Option<String> = if enabled {
            None
        } else if running {
            Some("larp is already running".to_string())
        } else if let Some(note) = blocked {
            Some(note.to_string())
        } else if self.launching.is_some() || self.nv_gate.is_some() {
            Some("A launch is starting".to_string())
        } else {
            pre.lines
                .iter()
                .find(|(holds, _)| !holds)
                .map(|(_, text)| text.clone())
        };
        // The button's gradient moves only while the window is in front and
        // no larp of this install runs (it asks for frames only then).
        let animate = {
            let viewport = ui.ctx().input(|i| i.viewport().clone());
            style::play_animates(
                viewport.focused,
                viewport.minimized,
                running || self.setup.install.larp_running || self.setup.larp_running,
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
                    if let Some(line) = self.setup.play_line(settings) {
                        ui.add(egui::Label::new(style::small_text(line, Tone::Accent)).truncate());
                    }
                    if let Some(note) = blocked {
                        ui.add(egui::Label::new(style::small_text(note, Tone::Warn)).truncate());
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
                    reason.as_deref(),
                    animate,
                )
                .clicked()
                {
                    save |= self.begin_launch(settings);
                }
                if running && style::danger_button(ui, "Stop").clicked() {
                    self.runner.stop();
                }
            });
        });
        save
    }

    /// What larp's NVIDIA driver step says about a launch now: on an NVIDIA
    /// card, with larp resolved, the status NotSet and no "don't ask again",
    /// the launch asks first; a status still being read is waited for.
    fn nv_decision(&self, settings: &Settings) -> Decision {
        nv_profile::decide(
            self.setup.install.vendor == Some(settings::GpuVendor::Nvidia),
            settings.resolved_larp_exe().is_some(),
            settings.larp_nv_profile_dont_ask,
            self.setup.nv.status.as_ref(),
            self.setup.nv.checking(),
        )
    }

    /// LAUNCH was pressed. On an NVIDIA card whose driver profile is not set
    /// up, larp's one-time question comes first (the launch goes on from it);
    /// otherwise the launch starts at once.
    fn begin_launch(&mut self, settings: &mut Settings) -> bool {
        if self.setup.install.vendor == Some(settings::GpuVendor::Nvidia)
            && let Some(exe) = settings.resolved_larp_exe()
        {
            // Read now when it was not yet (normally it is ready by now).
            self.setup.nv.request(&exe);
        }
        match LaunchGate::begin(self.nv_decision(settings), std::time::Instant::now()) {
            Some(gate) => {
                self.nv_gate = Some(gate);
                false
            }
            None => self.do_launch(settings, false),
        }
    }

    /// One frame of the question in front of a launch: waits for the status,
    /// draws the pop-up, and goes on with the launch (or drops it) as the
    /// buttons say. Returns whether the settings changed.
    fn nv_gate_frame(&mut self, ctx: &egui::Context, settings: &mut Settings) -> bool {
        let Some(mut gate) = self.nv_gate.take() else {
            return false;
        };
        let mut save = false;
        let decision = self.nv_decision(settings);
        let finished = self.setup.nv.take_result();
        let mut progress = gate.advance(decision, finished, std::time::Instant::now());
        if progress == Progress::Pending {
            let mb = nv_profile::choose_mb(self.setup.install.vram_bytes.unwrap_or(0));
            if let Some(button) = nv_modal(ctx, &gate, mb) {
                match gate.press(button, &mut settings.larp_nv_profile_dont_ask) {
                    Press::StartSet => match settings.resolved_larp_exe() {
                        Some(exe) => self.setup.nv.start_set(&exe, mb),
                        None => gate.step = Step::Failed("larp.exe was not found".to_string()),
                    },
                    Press::Launch => progress = Progress::Launch,
                    Press::LaunchAndSave => {
                        save = true;
                        progress = Progress::Launch;
                    }
                    Press::Cancel => progress = Progress::Cancel,
                    Press::Nothing => {}
                }
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        match progress {
            Progress::Pending => self.nv_gate = Some(gate),
            Progress::Launch => save |= self.do_launch(settings, false),
            Progress::Cancel => {}
        }
        save
    }

    /// Starts the launch: the saves are merged (once) and, when the runner is
    /// not the one that launched last, backed up first; a failed backup holds
    /// the launch back (`skip_backup` is "Launch anyway"). After a successful
    /// start the runner is remembered. Returns whether the settings changed.
    fn do_launch(&mut self, settings: &mut Settings, skip_backup: bool) -> bool {
        let mut save = false;
        self.launch_error = None;
        self.backup_blocked = None;
        let running = !crate::settings::larp_ini::running_larp_images().is_empty();
        save |= saves::ensure_merged(settings, running);
        let identity = saves::runner_identity(settings);
        if !skip_backup {
            match saves::prepare_launch(settings, &identity) {
                Ok(saves::Prep::BackedUp(Some(_))) => {
                    settings.last_backup = Some(crate::larp_update::unix_now());
                    save = true;
                }
                Ok(_) => {}
                Err(why) => {
                    self.backup_blocked = Some(why);
                    return save;
                }
            }
        }
        // What is launched is what the next start reopens with
        // (close-on-launch ends this window once it is up).
        persist(settings);
        let started = match launch::larp::spec(settings) {
            Ok(spec) => {
                if settings.close_on_launch {
                    // The window stays until the launch has survived a few
                    // seconds ([`Self::launch_poll`]); a quick failure is
                    // shown, not lost.
                    match launch::spawn_logged(&spec, &settings::logs_dir("larp")) {
                        Ok(launched) => {
                            self.log_view.clear();
                            self.launching = Some(launched);
                            true
                        }
                        Err(err) => {
                            self.launch_error = Some(format!("{err:#}"));
                            false
                        }
                    }
                } else if let Err(err) = self.runner.start_in(&spec, &settings::logs_dir("larp")) {
                    self.launch_error = Some(format!("{err:#}"));
                    false
                } else {
                    true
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

    /// The Saves row of the Game card: where the shared saves are, Open,
    /// Back up now, the one-time merge note and the last backup's age.
    fn saves_row(&mut self, ui: &mut egui::Ui, settings: &mut Settings) -> bool {
        let mut save = false;
        let shared = settings::shared_saves_dir();
        let text = shared
            .as_ref()
            .map(|dir| settings::truncate_middle(&dir.display().to_string(), 44))
            .unwrap_or_else(|| "(no LOCALAPPDATA)".to_string());
        style::row(ui, "Saves", |ui| {
            let width = ui.available_width();
            ui.allocate_ui_with_layout(
                egui::vec2(width, style::ROW_HEIGHT),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    if let Some(dir) = &shared {
                        if style::small_button(ui, "Back up now").clicked() {
                            self.saves_msg = Some(
                                match saves::backup_saves(
                                    dir,
                                    &settings::backups_dir(),
                                    "manual",
                                    &saves::local_stamp(),
                                ) {
                                    Ok(Some(zip)) => {
                                        settings.last_backup = Some(crate::larp_update::unix_now());
                                        save = true;
                                        (Tone::Good, format!("Backed up to {}", zip.display()))
                                    }
                                    Ok(None) => (Tone::Muted, "Nothing to back up yet".to_string()),
                                    Err(why) => (Tone::Bad, format!("Backup failed: {why}")),
                                },
                            );
                        }
                        if style::small_button(ui, "Open").clicked() {
                            let _ = std::fs::create_dir_all(dir);
                            let _ = std::process::Command::new("explorer").arg(dir).spawn();
                        }
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let path =
                            ui.add(egui::Label::new(style::mono(text, style::TEXT)).truncate());
                        if let Some(dir) = &shared {
                            path.on_hover_text(dir.display().to_string());
                        }
                    });
                },
            );
        });
        let last = match settings.last_backup {
            Some(at) => format!(
                "last backup {}",
                crate::larp_update::ago_text(crate::larp_update::unix_now().saturating_sub(at))
            ),
            None => "no backup yet".to_string(),
        };
        let line = format!("Shared by every translation layer and larp build · {last}");
        style::note(ui, line, Tone::Muted);
        // Shown for the first time: it counts as seen from now on (saved), and
        // stays up for the rest of this session, or until OK.
        if !self.saves_note_open && saves::merge_note(settings).is_some() {
            self.saves_note_open = true;
            settings.saves_note_seen = true;
            save = true;
        }
        if self.saves_note_open
            && let Some(note) = saves::merge_note_text(settings)
            && style::banner(ui, Tone::Accent, &note, Some("OK"))
        {
            self.saves_note_open = false;
        }
        if let Some((tone, message)) = &self.saves_msg {
            style::note(ui, message.clone(), *tone);
        }
        let running_any = !cfg!(test)
            && (self.runner.is_running()
                || !crate::settings::larp_ini::running_port_images().is_empty());
        save |= larp_ui::standalone_import_banner(
            ui,
            &mut self.standalone,
            settings,
            shared.as_deref(),
            &settings::backups_dir(),
            running_any,
        );
        save
    }
}

/// The status line over LAUNCH: not running, starting (with the survival
/// window), running, or how the last run ended. `starting` is the seconds
/// since a close-on-launch launch began, `began` the seconds since an
/// attached run began, `exited` its (code, seconds).
pub fn status_text(
    starting: Option<u64>,
    running: bool,
    began: Option<u64>,
    exited: Option<(i32, u64)>,
) -> String {
    if let Some(secs) = starting {
        return format!(
            "Starting… {secs}s — this window closes once it has run for {}s",
            launch::SURVIVAL_WINDOW.as_secs()
        );
    }
    match (running, exited) {
        (true, _) => {
            let secs = began.unwrap_or(0);
            format!(
                "Running for {}:{:02} — changes apply to the next launch",
                secs / 60,
                secs % 60
            )
        }
        (false, Some((code, secs))) => format!("Exited with code {code} after {secs}s"),
        (false, None) => "Not running".to_string(),
    }
}

/// The hero card's one line: "Ready to launch", or the first check that
/// does not hold.
pub fn hero_status(pre: &Preflight) -> (Tone, String) {
    match pre.lines.iter().find(|(holds, _)| !holds) {
        None => (Tone::Good, "Ready to launch".to_string()),
        Some((_, text)) => (Tone::Bad, text.clone()),
    }
}

/// "All checks passed (N)" when every check holds (the Checks card then
/// folds into one row); `None` while any fails (it stays open).
pub fn checks_summary(pre: &Preflight) -> Option<String> {
    (!pre.lines.is_empty() && pre.lines.iter().all(|(holds, _)| *holds))
        .then(|| format!("All checks passed ({})", pre.lines.len()))
}

/// A check line: a green dot when it holds, a red one (and red text) when it
/// does not, then the text.
fn check_line(ui: &mut egui::Ui, holds: bool, text: &str, _tone: Tone) {
    let tone = if holds { Tone::Good } else { Tone::Bad };
    style::status_row(ui, tone, text, None);
}

/// The Game card's status line under the path rows, and its validation
/// issues.
pub(crate) fn game_status(ui: &mut egui::Ui, settings: &Settings, issues: &[Issue]) {
    let found = settings.resolved_game_exe();
    match &found {
        Some(exe)
            if exe
                .file_name()
                .is_some_and(|n| n == "game_scarlett_master.exe") =>
        {
            check_line(ui, true, "Found game_scarlett_master.exe", Tone::Good);
        }
        Some(exe) => {
            let name = exe
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            check_line(ui, true, &format!("Using {name}"), Tone::Good);
        }
        None if settings.game_dir.is_some() => {
            check_line(ui, false, "No game executable found in folder", Tone::Bad);
        }
        None => {
            style::note(
                ui,
                "Pick the folder the game lives in — its executable is found for you.",
                Tone::Muted,
            );
        }
    }
    for issue in issues.iter().filter(|issue| issue.field == "game_dir") {
        let tone = match issue.severity {
            Severity::Block => Tone::Bad,
            Severity::Warn => Tone::Warn,
        };
        let tag = match issue.severity {
            Severity::Block => "BLOCK",
            Severity::Warn => "WARN",
        };
        style::status_row(ui, tone, &format!("{tag} {}", issue.message), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::larp_update::{RepoState, UpdateStatus};
    use std::time::SystemTime;

    /// Every text a headless pass of the page draws, one per line.
    fn drawn(page: &mut LarpPage, settings: &mut Settings, adapters: &[AdapterInfo]) -> String {
        fn collect(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(text) => out.push(text.galley.text().to_string()),
                egui::epaint::Shape::Vec(shapes) => {
                    shapes.iter().for_each(|shape| collect(shape, out))
                }
                _ => {}
            }
        }
        // The fake larp.exe of the fixtures is never run by the NVIDIA check.
        page.setup.nv.pretend_reading(settings.resolved_larp_exe());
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
            dedicated_vram_bytes: 16 << 30,
            luid: 1,
            is_hardware: true,
            sm66: true,
            mesh_shaders: true,
            note: String::new(),
        }
    }

    /// A temp tree with a fake game and a fake larp.exe, as the settings
    /// the page draws (so no real file of the machine is looked at).
    fn fixture() -> (tempfile::TempDir, Settings) {
        let dir = tempfile::tempdir().expect("a temp dir");
        std::fs::write(dir.path().join("larp.exe"), b"MZ").expect("a larp");
        std::fs::write(dir.path().join("game_scarlett_master.exe"), b"MZ").expect("a game");
        let settings = Settings {
            larp_exe: Some(dir.path().join("larp.exe")),
            game_dir: Some(dir.path().to_path_buf()),
            ..Default::default()
        };
        (dir, settings)
    }

    fn update_status() -> UpdateStatus {
        UpdateStatus {
            checked_at: SystemTime::now(),
            behind: 34,
            ahead: 0,
            commits: Vec::new(),
            new_tags: vec!["v1.1.0-amd".into()],
            error: None,
            warning: None,
        }
    }

    #[test]
    fn the_sub_tabs_are_launch_setup_settings_and_setup_carries_the_badge() {
        assert_eq!(SubTab::default(), SubTab::Launch, "it opens on Launch");
        let labels: Vec<&str> = SubTab::ALL.iter().map(|s| s.label(false)).collect();
        assert_eq!(labels, ["Launch", "Setup", "Settings"]);
        assert_eq!(SubTab::Setup.label(true), "Setup (update)");
        assert_eq!(SubTab::Launch.label(true), "Launch");
        assert_eq!(SubTab::Settings.label(true), "Settings");
        let (_dir, mut settings) = fixture();
        let mut page = LarpPage::new();
        let adapters = [card("AMD Radeon RX 9070 XT", 0x1002)];
        let text = drawn(&mut page, &mut settings, &adapters);
        for label in ["Launch", "Setup", "Settings"] {
            assert!(text.lines().any(|l| l == label), "{label}: {text}");
        }
        assert!(!text.contains("Setup (update)"), "{text}");
        // An update waiting marks the Setup tab.
        page.setup.status = Some(update_status());
        assert!(page.update_available(&settings));
        let text = drawn(&mut page, &mut settings, &adapters);
        assert!(text.lines().any(|l| l == "Setup (update)"), "{text}");
    }

    #[test]
    fn a_release_update_marks_the_setup_tab_and_wins_over_the_clone() {
        use crate::larp_release::{Flavor, Installed, ReleaseInfo};
        let (_dir, mut settings) = fixture();
        let mut page = LarpPage::new();
        let adapters = [card("AMD Radeon RX 9070 XT", 0x1002)];
        page.setup.status = Some(update_status());
        page.setup.install.installed = Some(Installed {
            tag: "v1.0.11-amd".into(),
            build: Flavor::Amd,
            asset: String::new(),
            sha256: String::new(),
            installed_at: 0,
        });
        page.setup.install.latest = Some(ReleaseInfo {
            tag: "v1.1.2-amd".into(),
            name: String::new(),
            flavor: Flavor::Amd,
            prerelease: false,
            published_at: "2026-12-05T00:00:00Z".into(),
            html_url: String::new(),
            asset_name: String::new(),
            size: 1,
            url: String::new(),
            source: crate::larp_release::Source::GitHub,
            sha256: String::new(),
            history: Vec::new(),
        });
        let text = drawn(&mut page, &mut settings, &adapters);
        // The GPU the page saw made the automatic build the AMD one.
        assert_eq!(page.setup.install.vendor, Some(settings::GpuVendor::Amd));
        assert_eq!(page.setup.badge(&settings).as_deref(), Some("v1.1.2-amd"));
        assert!(
            text.contains("larp update available (v1.1.2-amd) — see Setup"),
            "{text}"
        );
        assert!(text.lines().any(|l| l == "Setup (update)"), "{text}");
    }

    #[test]
    fn the_setup_tab_leads_with_larp_for_this_pc_and_folds_the_clone_flow_away() {
        let (_dir, mut settings) = fixture();
        let mut page = LarpPage::new();
        let adapters = [card("AMD Radeon RX 9070 XT", 0x1002)];
        page.sub = SubTab::Setup;
        let text = drawn(&mut page, &mut settings, &adapters);
        assert!(text.lines().any(|l| l == "LARP FOR THIS PC"), "{text}");
        assert!(text.lines().any(|l| l == "GPU"), "{text}");
        assert!(text.contains("AMD Radeon RX 9070 XT"), "{text}");
        assert!(text.contains("BUILD FROM SOURCE (ADVANCED)"), "{text}");
        // Collapsed: the clone cards are not drawn.
        assert!(!text.lines().any(|l| l == "Updates"), "{text}");
        assert!(!text.lines().any(|l| l == "Build"), "{text}");
    }

    #[test]
    fn the_launch_tab_has_its_groups_and_a_pinned_launch_bar() {
        let (_dir, mut settings) = fixture();
        let mut page = LarpPage::new();
        let adapters = [card("AMD Radeon RX 9070 XT", 0x1002)];
        let text = drawn(&mut page, &mut settings, &adapters);
        // The scrolling groups.
        for heading in [
            "GAME",
            "GRAPHICS — AMD RADEON RX 9070 XT",
            "MEMORY",
            "CHECKS",
            "LOG",
        ] {
            assert!(text.lines().any(|l| l == heading), "{heading}: {text}");
        }
        assert!(
            text.contains("Profile") && text.contains("Textures"),
            "{text}"
        );
        assert!(text.contains("Quiet logs"), "{text}");
        assert!(text.contains("Found game_scarlett_master.exe"), "{text}");
        // This fixture has a failing check: the hero says which, and the
        // Checks card stays open with every row.
        assert!(!text.lines().any(|l| l == "Ready to launch"), "{text}");
        assert!(!text.contains("All checks passed"), "{text}");
        assert!(text.contains("larp's D3D12 runtime is missing"), "{text}");
        assert!(text.contains("SDL3.dll not found"), "{text}");
        // The pinned bar.
        assert!(text.lines().any(|l| l == "LAUNCH"), "{text}");
        assert!(text.contains("Not running"), "{text}");
        assert!(
            text.contains("Close launcher on launch (frees its video memory for the game)"),
            "{text}"
        );
        assert!(!text.contains("Stop"), "{text}");
        // The other sub-tabs' content is not drawn.
        assert!(
            !text.contains("Reset to defaults") && !text.contains("Updates"),
            "{text}"
        );
    }

    /// The Launch tab tells a keyboard without arrow keys that every option of
    /// the in-game menu is in Settings → Game settings, and its button goes
    /// there.
    #[test]
    fn the_launch_tab_points_a_keyboard_without_arrow_keys_at_game_settings() {
        fn collect(shape: &egui::epaint::Shape, out: &mut Vec<(String, egui::Pos2, egui::Vec2)>) {
            match shape {
                egui::epaint::Shape::Text(text) => {
                    out.push((text.galley.text().to_string(), text.pos, text.galley.size()))
                }
                egui::epaint::Shape::Vec(shapes) => {
                    shapes.iter().for_each(|shape| collect(shape, out))
                }
                _ => {}
            }
        }
        let (_dir, mut settings) = fixture();
        let adapters = [card("AMD Radeon RX 9070 XT", 0x1002)];
        let mut page = LarpPage::new();
        let text = drawn(&mut page, &mut settings, &adapters);
        assert!(text.contains(NO_ARROW_KEYS_NOTE), "{text}");
        assert!(text.lines().any(|l| l == "Open Game settings"), "{text}");
        // The FPS row beside it offers 120 and 240.
        assert!(text.lines().any(|l| l == "FPS cap"), "{text}");
        for label in ["120", "240"] {
            assert!(text.lines().any(|l| l == label), "{label}: {text}");
        }
        assert_eq!(
            NO_ARROW_KEYS_NOTE,
            "No arrow keys for the in-game menu (F10)? Every option it has is in Settings → Game settings."
        );
        // A click on the button: Settings, with the Game settings tab (not the
        // Flags one the page was left on).
        page.settings_tab = SettingsTab::Flags;
        let ctx = egui::Context::default();
        let mut pass = |page: &mut LarpPage, events: Vec<egui::Event>| {
            page.setup.nv.pretend_reading(settings.resolved_larp_exe());
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    page.show(ui, &mut settings, &adapters, true);
                },
            );
            output.textures_delta.clear();
            let mut texts = Vec::new();
            for clipped in &output.shapes {
                collect(&clipped.shape, &mut texts);
            }
            texts
        };
        pass(&mut page, Vec::new());
        let texts = pass(&mut page, Vec::new());
        let (_, at, size) = texts
            .iter()
            .find(|(text, _, _)| text == "Open Game settings")
            .expect("the button");
        let pos = *at + *size / 2.0;
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        assert_eq!(page.sub, SubTab::Launch);
        pass(
            &mut page,
            vec![egui::Event::PointerMoved(pos), press(true), press(false)],
        );
        assert_eq!(page.sub, SubTab::Settings);
        assert_eq!(page.settings_tab, SettingsTab::Game);
        // And the page now draws Game settings, not the Launch tab.
        let text = pass(&mut page, Vec::new())
            .into_iter()
            .map(|(text, _, _)| text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.lines().any(|l| l == "Game settings"), "{text}");
        assert!(!text.contains(NO_ARROW_KEYS_NOTE), "{text}");
    }

    #[test]
    fn the_bar_shows_the_update_line_and_the_build_block_note() {
        let (_dir, mut settings) = fixture();
        let mut page = LarpPage::new();
        page.setup.status = Some(update_status());
        let text = drawn(&mut page, &mut settings, &[]);
        assert!(
            text.contains("larp update available (v1.1.0-amd) — see Setup"),
            "{text}"
        );
        assert!(!text.contains("larp is being built"), "{text}");
        page.setup.run_state = Some(crate::larp_update::RunState::Running {
            step: 1,
            total: 2,
            label: "Build larp".into(),
        });
        let text = drawn(&mut page, &mut settings, &[]);
        assert!(
            text.contains("larp is being built — wait for the Setup tab to finish"),
            "{text}"
        );
        assert!(
            text.lines().any(|l| l == "LAUNCH"),
            "the button stays, disabled: {text}"
        );
    }

    #[test]
    fn the_status_line_follows_the_launch() {
        assert_eq!(status_text(None, false, None, None), "Not running");
        assert_eq!(
            status_text(Some(3), false, None, None),
            "Starting… 3s — this window closes once it has run for 10s"
        );
        assert_eq!(
            status_text(None, true, Some(125), None),
            "Running for 2:05 — changes apply to the next launch"
        );
        assert_eq!(
            status_text(None, false, None, Some((3, 7))),
            "Exited with code 3 after 7s"
        );
        // Starting wins over everything else.
        assert!(status_text(Some(0), true, Some(9), Some((1, 1))).starts_with("Starting"));
    }

    #[test]
    fn the_setup_and_settings_sub_tabs_draw_their_own_content() {
        let (_dir, mut settings) = fixture();
        let mut page = LarpPage::new();
        let adapters = [card("AMD Radeon RX 9070 XT", 0x1002)];
        page.sub = SubTab::Setup;
        page.setup.repo = Some(PathBuf::from(r"D:\larp"));
        page.setup.repo_state = Some(RepoState {
            branch: Some("amd-test".into()),
            head: "88f6950".into(),
            head_subject: "AMD: fix".into(),
            head_tag: Some("v1.0.11-amd".into()),
            upstream: Some("origin/amd-test".into()),
            dirty: false,
            changes: Vec::new(),
            exe_built: None,
        });
        page.setup.status = Some(update_status());
        page.setup.advanced_open = true;
        let text = drawn(&mut page, &mut settings, &adapters);
        for heading in ["larp", "Updates", "Build"] {
            assert!(text.lines().any(|l| l == heading), "{heading}: {text}");
        }
        assert!(text.contains("Update available: 34 new commits"), "{text}");
        assert!(!text.lines().any(|l| l == "LAUNCH"), "{text}");
        page.sub = SubTab::Settings;
        let text = drawn(&mut page, &mut settings, &adapters);
        assert!(text.contains("Reset to defaults"), "{text}");
        assert!(text.contains("Search settings…"), "{text}");
        assert!(!text.lines().any(|l| l == "LAUNCH"), "{text}");
    }

    #[test]
    fn the_settings_sub_tab_has_game_settings_and_flags_inside() {
        assert_eq!(SettingsTab::default(), SettingsTab::Game);
        let labels: Vec<&str> = SettingsTab::ALL.iter().map(|t| t.label()).collect();
        assert_eq!(labels, ["Game settings", "Flags"]);
        let (_dir, mut settings) = fixture();
        let mut page = LarpPage::new();
        let adapters = [card("AMD Radeon RX 9070 XT", 0x1002)];
        page.sub = SubTab::Settings;
        // Game settings first, unchanged, with the inner tab bar above it.
        let text = drawn(&mut page, &mut settings, &adapters);
        assert!(text.lines().any(|l| l == "Game settings"), "{text}");
        assert!(text.lines().any(|l| l == "Flags"), "{text}");
        assert!(
            text.contains("Reset to defaults") && text.contains("Search settings…"),
            "{text}"
        );
        assert!(!text.contains("Search flags…"), "{text}");
        // The Flags tab.
        page.settings_tab = SettingsTab::Flags;
        let text = drawn(&mut page, &mut settings, &adapters);
        assert!(text.contains("Search flags…"), "{text}");
        assert!(
            text.contains(crate::settings::larp_flags_tab::INTRO),
            "{text}"
        );
        assert!(text.lines().any(|l| l == "SET BY THE LAUNCHER"), "{text}");
        assert!(!text.contains("Search settings…"), "{text}");
    }

    #[test]
    fn the_launch_tab_notes_the_flags_the_user_set() {
        let (_dir, mut settings) = fixture();
        let mut page = LarpPage::new();
        let adapters = [card("AMD Radeon RX 9070 XT", 0x1002)];
        let text = drawn(&mut page, &mut settings, &adapters);
        assert!(!text.contains("set in Settings"), "{text}");
        crate::larp_flags::set_state(
            &mut settings,
            "LARP_PIPELINE_WAIT_MS",
            crate::larp_flags::FlagState::Value("8".into()),
        );
        let text = drawn(&mut page, &mut settings, &adapters);
        assert!(text.contains("1 flag set in Settings › Flags"), "{text}");
        crate::larp_flags::set_state(
            &mut settings,
            "LARP_HOST_MAX_WAVE",
            crate::larp_flags::FlagState::Off,
        );
        let text = drawn(&mut page, &mut settings, &adapters);
        assert!(text.contains("2 flags set in Settings › Flags"), "{text}");
    }

    #[test]
    fn the_saves_row_shows_the_shared_folder_the_buttons_and_the_one_time_note() {
        let (_dir, mut settings) = fixture();
        let mut page = LarpPage::new();
        let adapters = [card("AMD Radeon RX 9070 XT", 0x1002)];
        let text = drawn(&mut page, &mut settings, &adapters);
        assert!(text.lines().any(|l| l == "Saves"), "{text}");
        assert!(text.lines().any(|l| l == "Open"), "{text}");
        assert!(text.lines().any(|l| l == "Back up now"), "{text}");
        assert!(
            text.contains("Shared by every translation layer and larp build · no backup yet"),
            "{text}"
        );
        assert!(!text.contains("Your newest saves"), "{text}");
        // A backup is a few hours old; a merge happened and its note is up.
        settings.last_backup = Some(crate::larp_update::unix_now() - 3 * 3600);
        settings.saves_merged_from = Some("D:\\old\\data".into());
        settings.saves_merge_backup = Some("D:\\backups\\saves-x-before-merge.zip".into());
        let text = drawn(&mut page, &mut settings, &adapters);
        assert!(text.contains("· last backup 3 h ago"), "{text}");
        assert!(
            text.contains(
                "Your newest saves (from D:\\old\\data) are now in larp's standard save folder"
            ),
            "{text}"
        );
        assert!(
            text.contains("backed up to D:\\backups\\saves-x-before-merge.zip"),
            "{text}"
        );
        assert!(text.lines().any(|l| l == "OK"), "{text}");
        // It counted as seen when it was drawn, and stays up this session.
        assert!(settings.saves_note_seen);
        let text = drawn(&mut page, &mut settings, &adapters);
        assert!(text.contains("Your newest saves"), "{text}");
        // A later start (a fresh page, the persisted flag): not drawn.
        let mut later = LarpPage::new();
        let text = drawn(&mut later, &mut settings, &adapters);
        assert!(!text.contains("Your newest saves"), "{text}");
    }

    #[test]
    fn drawing_the_launch_tab_with_an_unseen_note_marks_it_seen_and_asks_for_a_save() {
        let (_dir, mut settings) = fixture();
        let adapters = [card("AMD Radeon RX 9070 XT", 0x1002)];
        settings.saves_merged_from = Some("D:\\old\\data".into());
        assert!(!settings.saves_note_seen);
        let mut page = LarpPage::new();
        let ctx = egui::Context::default();
        let run = |page: &mut LarpPage, settings: &mut Settings| {
            let mut asked = false;
            for _ in 0..3 {
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    asked |= page.show(ui, settings, &adapters, true);
                });
                output.textures_delta.clear();
            }
            asked
        };
        // The first draw: seen, and the settings have to be saved.
        assert!(run(&mut page, &mut settings));
        assert!(settings.saves_note_seen);
        // Later draws of the same session ask for nothing more.
        assert!(!run(&mut page, &mut settings));
        // On another tab it is not drawn, so nothing is marked.
        let mut fresh_settings = Settings {
            saves_merged_from: Some("D:\\old\\data".into()),
            ..settings.clone()
        };
        fresh_settings.saves_note_seen = false;
        let mut other = LarpPage::new();
        other.sub = SubTab::Setup;
        assert!(!run(&mut other, &mut fresh_settings));
        assert!(
            !fresh_settings.saves_note_seen,
            "only the Launch tab shows it"
        );
    }

    #[test]
    fn a_launch_held_back_by_a_failed_backup_offers_launch_anyway() {
        let (_dir, mut settings) = fixture();
        let mut page = LarpPage::new();
        let adapters = [card("AMD Radeon RX 9070 XT", 0x1002)];
        let text = drawn(&mut page, &mut settings, &adapters);
        assert!(!text.contains("Launch anyway"), "{text}");
        page.backup_blocked = Some(
            "The saves could not be backed up before switching runner (disk full)".to_string(),
        );
        let text = drawn(&mut page, &mut settings, &adapters);
        assert!(
            text.contains("The saves could not be backed up before switching runner (disk full)"),
            "{text}"
        );
        assert!(text.lines().any(|l| l == "Launch anyway"), "{text}");
    }

    #[test]
    fn a_source_builds_runtime_is_copied_on_a_thread_and_the_checks_follow() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let package = dir.path().join("larp");
        let release = dir.path().join("clone").join("target").join("release");
        for file in [
            package.join("bin").join("larp.exe"),
            package.join("bin").join("D3D12").join("D3D12Core.dll"),
            package
                .join("bin")
                .join("fsr")
                .join("amd_fidelityfx_loader_dx12.dll"),
            package.join("bin").join("dlss").join("nvngx_dlss.dll"),
            release.join("larp.exe"),
        ] {
            std::fs::create_dir_all(file.parent().expect("a dir")).expect("dirs");
            std::fs::write(&file, b"MZ").expect("a file");
        }
        let mut settings = Settings {
            larp_exe: Some(release.join("larp.exe")),
            larp_home: Some(package),
            ..Default::default()
        };
        let mut page = LarpPage::new();
        let ctx = egui::Context::default();
        page.tick(&ctx, &mut settings);
        // Started: the line says so (the copy may already be done on a fast disk).
        let started = page.runtime_note.clone().expect("a note while copying");
        assert!(
            started.0 == RUNTIME_COPYING || started.0.starts_with("Copied "),
            "{}",
            started.0
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while page.runtime_rx.is_some() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
            page.tick(&ctx, &mut settings);
        }
        assert!(page.runtime_rx.is_none(), "the copy finished");
        assert_eq!(
            page.runtime_note.as_ref().map(|(text, _)| text.as_str()),
            Some("Copied 3 runtime files from the installed larp")
        );
        assert!(release.join("D3D12").join("D3D12Core.dll").is_file());
        assert!(release.join("dlss").join("nvngx_dlss.dll").is_file());
        // Once for each larp.exe: another tick does not start another copy.
        page.tick(&ctx, &mut settings);
        assert!(page.runtime_rx.is_none());
        // The Checks (re-evaluated on every frame) are happy about the runtime.
        let lines = launch::larp::preflight(&settings, &[]).lines;
        assert!(
            lines
                .iter()
                .any(|(holds, text)| *holds && text.starts_with("D3D12 runtime")),
            "{lines:?}"
        );
        assert_eq!(
            runtime_copied_text(1),
            "Copied 1 runtime files from the installed larp"
        );
    }

    // -- larp's one-time NVIDIA driver question ---------------------------------

    use crate::larp_nv_profile::Status;

    fn nv_page(vendor: settings::GpuVendor, status: Option<Status>) -> LarpPage {
        let mut page = LarpPage::new();
        page.setup.install.vendor = Some(vendor);
        page.setup.nv.status = status;
        page
    }

    #[test]
    fn the_launch_asks_on_nvidia_only_when_the_profile_is_not_set_and_not_declined_for_good() {
        let (_dir, mut settings) = fixture();
        let nvidia = settings::GpuVendor::Nvidia;
        // NVIDIA, not set up: ask.
        let page = nv_page(nvidia, Some(Status::NotSet));
        assert_eq!(page.nv_decision(&settings), Decision::Ask);
        // Already set, no driver, unknown: launch as usual.
        for status in [
            Status::Set(2048),
            Status::NotNvidia,
            Status::Unknown("x".into()),
        ] {
            let page = nv_page(nvidia, Some(status));
            assert_eq!(page.nv_decision(&settings), Decision::Go);
        }
        // AMD and Intel (any other make) never see it.
        for vendor in [settings::GpuVendor::Amd, settings::GpuVendor::Other] {
            let page = nv_page(vendor, Some(Status::NotSet));
            assert_eq!(page.nv_decision(&settings), Decision::Go);
        }
        // "Don't ask again" is remembered.
        settings.larp_nv_profile_dont_ask = true;
        let page = nv_page(nvidia, Some(Status::NotSet));
        assert_eq!(page.nv_decision(&settings), Decision::Go);
        settings.larp_nv_profile_dont_ask = false;
        // No larp.exe resolves: nothing to ask about.
        let none = Settings {
            larp_home: Some(std::env::temp_dir().join("emu-launcher-no-larp-here")),
            ..Default::default()
        };
        assert_eq!(
            page_decision(&nv_page(nvidia, Some(Status::NotSet)), &none),
            Decision::Go
        );
        // A status still being read is waited for; unread and not running: go.
        let page = nv_page(nvidia, None);
        assert_eq!(page.nv_decision(&settings), Decision::Go);
    }

    fn page_decision(page: &LarpPage, settings: &Settings) -> Decision {
        page.nv_decision(settings)
    }

    #[test]
    fn the_gate_pop_up_shows_the_question_the_work_and_the_failure() {
        let (_dir, mut settings) = fixture();
        let adapters = [card("NVIDIA GeForce RTX 4070", 0x10DE)];
        let mut page = LarpPage::new();
        // The question, with the heap for this card (12 GiB: 2048 MiB).
        page.nv_gate = LaunchGate::begin(Decision::Ask, std::time::Instant::now());
        let text = drawn(&mut page, &mut settings, &adapters);
        assert!(text.lines().any(|l| l == "One-time NVIDIA setup"), "{text}");
        assert!(
            text.contains("Before the first launch, larp needs NVIDIA's shader heap raised to"),
            "{text}"
        );
        assert!(text.contains("device-lost crashes (0x887A0005)"), "{text}");
        for button in ["Set up now", "Not now", "Don't ask again"] {
            assert!(text.lines().any(|l| l == button), "{button}: {text}");
        }
        // While Windows asks.
        page.nv_gate = Some(LaunchGate {
            step: Step::Setting,
        });
        let text = drawn(&mut page, &mut settings, &adapters);
        assert!(text.contains("waiting for Windows permission"), "{text}");
        assert!(!text.lines().any(|l| l == "Set up now"), "{text}");
        // A declined prompt: the message, Launch anyway and Cancel.
        page.nv_gate = Some(LaunchGate {
            step: Step::Failed(nv_profile::SetResult::Declined.message()),
        });
        let text = drawn(&mut page, &mut settings, &adapters);
        assert!(
            text.contains("Not set up: Windows permission was declined"),
            "{text}"
        );
        assert!(text.lines().any(|l| l == "Launch anyway"), "{text}");
        assert!(text.lines().any(|l| l == "Cancel"), "{text}");
        // The pop-up's text while the status is awaited.
        let lines = texts_of(|ctx| {
            nv_modal(
                ctx,
                &LaunchGate::begin(Decision::Wait, std::time::Instant::now()).expect("a gate"),
                2048,
            );
        });
        assert!(
            lines
                .iter()
                .any(|l| l == "Checking the NVIDIA driver profile…"),
            "{lines:?}"
        );
        // LAUNCH is off while the question is up.
        page.nv_gate = LaunchGate::begin(Decision::Ask, std::time::Instant::now());
        assert!(page.nv_gate.is_some());
    }

    fn texts_of(mut run: impl FnMut(&egui::Context)) -> Vec<String> {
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
        for _ in 0..3 {
            output = ctx.run_ui(egui::RawInput::default(), |ui| run(ui.ctx()));
            output.textures_delta.clear();
        }
        let mut lines = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut lines);
        }
        lines
    }

    #[test]
    fn the_setup_tab_row_is_for_nvidia_with_a_larp_and_hidden_for_amd_and_intel() {
        let (_dir, mut settings) = fixture();
        let adapters_nv = [card("NVIDIA GeForce RTX 4070", 0x10DE)];
        let adapters_amd = [card("AMD Radeon RX 9070 XT", 0x1002)];
        let adapters_intel = [card("Intel Arc A770", 0x8086)];
        // Not set (NVIDIA): the row and the button.
        let mut page = nv_page(settings::GpuVendor::Nvidia, Some(Status::NotSet));
        page.sub = SubTab::Setup;
        let text = drawn(&mut page, &mut settings, &adapters_nv);
        assert!(
            text.contains("NVIDIA driver profile: not set (the driver's 512 MiB)"),
            "{text}"
        );
        assert!(
            text.lines().any(|l| l == "Set up (asks for admin once)"),
            "{text}"
        );
        // Set: the tick.
        page.setup.nv.status = Some(Status::Set(2048));
        let text = drawn(&mut page, &mut settings, &adapters_nv);
        assert!(
            text.contains("NVIDIA driver profile: shader heap 2048 MiB (set)"),
            "{text}"
        );
        // No NVIDIA driver on an NVIDIA card: nothing to show.
        page.setup.nv.status = Some(Status::NotNvidia);
        let text = drawn(&mut page, &mut settings, &adapters_nv);
        assert!(!text.contains("NVIDIA driver profile"), "{text}");
        // AMD and Intel: never.
        for adapters in [&adapters_amd, &adapters_intel] {
            let mut page = LarpPage::new();
            page.sub = SubTab::Setup;
            page.setup.nv.status = Some(Status::NotSet);
            let text = drawn(&mut page, &mut settings, adapters);
            assert!(!text.contains("NVIDIA driver profile"), "{text}");
            assert!(!text.contains("asks for admin"), "{text}");
        }
    }

    #[test]
    fn the_hero_and_the_checks_card_follow_the_checks() {
        let pass = Preflight {
            ok: true,
            lines: vec![
                (true, "Game game_scarlett_master.exe".to_string()),
                (true, "larp.exe built just now".to_string()),
                (true, "D3D12 runtime found".to_string()),
            ],
        };
        assert_eq!(
            hero_status(&pass),
            (Tone::Good, "Ready to launch".to_string())
        );
        assert_eq!(
            checks_summary(&pass).as_deref(),
            Some("All checks passed (3)")
        );
        // One failing check: the hero names the first, the card stays open.
        let mut fail = Preflight {
            ok: false,
            lines: pass.lines.clone(),
        };
        fail.lines[1] = (false, "larp.exe not found".to_string());
        fail.lines[2] = (false, "D3D12 runtime missing".to_string());
        assert_eq!(
            hero_status(&fail),
            (Tone::Bad, "larp.exe not found".to_string())
        );
        assert_eq!(checks_summary(&fail), None);
        // Nothing to check: no summary.
        let none = Preflight {
            ok: true,
            lines: Vec::new(),
        };
        assert_eq!(checks_summary(&none), None);
    }
}
