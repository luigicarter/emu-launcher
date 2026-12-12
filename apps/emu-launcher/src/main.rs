//! emu launcher: one standalone window for launching emulators, in a refined
//! dark look ([`emu_launcher::style`]). The top bar has a tab per emulator
//! (larp, and VODKA, which is greyed out unless the card is NVIDIA's) and the
//! active GPU; larp's page has three sub-tabs, Launch, Setup and Settings,
//! VODKA's one page of its own.
//!
//! Two switches run without a window: `--setup-larp` (install or update larp
//! for this PC) and `--update` (update this exe from its GitHub releases).
//! The release exe has no console of its own; the headless modes attach to
//! the one they were started from, and always write their log file.

// The release exe opens no console window (a debug build keeps its console).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;

use eframe::egui;

use emu_launcher::emulators::{self, Emulator};
use emu_launcher::gpu::{ScanState, ScanWatcher};
use emu_launcher::larp_install;
use emu_launcher::larp_page::LarpPage;
use emu_launcher::larp_update;
use emu_launcher::port_page::PortPage;
use emu_launcher::ports::PortId;
use emu_launcher::self_update::{self, SelfUpdater};
use emu_launcher::settings::{self, Settings};
use emu_launcher::style;
use emu_launcher::update_popup::{self, PopupState};
use emu_launcher::vodka_page::VodkaPage;

/// What the command line asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// The window (no arguments, or any argument that is not a switch below).
    Gui,
    /// `--setup-larp`: install or update larp for this PC, no window.
    SetupLarp,
    /// `--update`: update this exe, no window, no restart.
    Update,
}

/// The mode of a command line (without the program name): the first switch
/// that is known wins; anything else is ignored and starts the window.
fn parse_mode<I: IntoIterator<Item = String>>(args: I) -> Mode {
    for arg in args {
        match arg.as_str() {
            "--update" => return Mode::Update,
            "--setup-larp" => return Mode::SetupLarp,
            _ => {}
        }
    }
    Mode::Gui
}

/// The release exe has no console: when started from one, writes to it (a
/// redirected stdout or stderr is left alone). Best effort.
fn attach_parent_console() {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_HANDLE,
        STD_OUTPUT_HANDLE, SetStdHandle,
    };
    // SAFETY: plain console calls; the handle given to `SetStdHandle` belongs
    // to a file that is deliberately kept open (leaked) for the whole run.
    unsafe {
        if AttachConsole(ATTACH_PARENT_PROCESS).is_err() {
            return;
        }
        let unset = |which: STD_HANDLE| match GetStdHandle(which) {
            Ok(handle) => handle.is_invalid() || handle.0.is_null(),
            Err(_) => true,
        };
        if !(unset(STD_OUTPUT_HANDLE) || unset(STD_ERROR_HANDLE)) {
            return;
        }
        if let Ok(console) = std::fs::OpenOptions::new().write(true).open("CONOUT$") {
            let handle = HANDLE(console.as_raw_handle());
            for which in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                if unset(which) {
                    let _ = SetStdHandle(which, handle);
                }
            }
            std::mem::forget(console);
        }
    }
}

/// `emu-launcher --update`: updates this exe from the launcher's GitHub
/// releases without a window or a restart; exit 0 for updated, up to date or
/// no releases yet, 1 for a failure. The steps go to stdout and to
/// `logs\launcher\update-<time>.log`.
fn update_self() -> i32 {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => {
            println!("emu launcher: cannot tell where this exe is: {error}");
            return 1;
        }
    };
    let env = self_update::HeadlessEnv {
        exe,
        log_path: settings::logs_dir("launcher").join(larp_update::update_log_name()),
    };
    let code = self_update::run_headless_for_real(&env);
    match std::fs::read_to_string(&env.log_path) {
        Ok(log) => print!("{log}"),
        Err(_) => println!("emu launcher: no log was written"),
    }
    println!("log: {}", env.log_path.display());
    code
}

/// `emu-launcher --setup-larp`: installs, updates or switches larp for this
/// PC with the saved settings, without a window, and exits with 0 (done or up
/// to date) or 1 (failed). Its steps go to stdout and to
/// `logs\larp\setup-<time>.log`.
fn setup_larp() -> i32 {
    let settings = settings::load();
    let adapters = emu_launcher::gpu::scan();
    let vendor = settings::active_adapter(&settings, &adapters)
        .map(|card| settings::GpuVendor::from_vendor_id(card.vendor_id));
    let env = larp_install::HeadlessEnv {
        downloads: settings::base_dir().join("downloads"),
        log_path: settings::logs_dir("larp").join(larp_update::setup_log_name()),
    };
    let code = larp_install::run_headless(
        &settings,
        vendor,
        &env,
        None,
        &settings::larp_ini::running_larp_images,
    );
    match std::fs::read_to_string(&env.log_path) {
        Ok(log) => print!("{log}"),
        Err(_) => println!("emu launcher: no log was written"),
    }
    println!("log: {}", env.log_path.display());
    code
}

/// The window icon: the same art as the exe's icon resource (assets/make_icon.py).
fn app_icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"))
        .expect("assets/icon.png is a build-time asset and must be a valid PNG")
}

fn main() -> Result<(), eframe::Error> {
    match parse_mode(std::env::args().skip(1)) {
        Mode::SetupLarp => {
            attach_parent_console();
            std::process::exit(setup_larp());
        }
        Mode::Update => {
            attach_parent_console();
            std::process::exit(update_self());
        }
        Mode::Gui => {}
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("emu launcher")
            .with_icon(app_icon())
            .with_inner_size([980.0, 820.0])
            .with_min_inner_size([720.0, 600.0]),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "emu launcher",
        options,
        Box::new(|cc| {
            style::apply(&cc.egui_ctx);
            // First start: the earlier launchers' settings and logs are
            // carried over into the base folder (theirs stay untouched).
            let settings = settings::load_and_migrate();
            // The exe as this process started (an update renames it aside
            // while it runs). Old copies from an earlier update go; the
            // newest release is looked for once, in the background.
            let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("emu-launcher.exe"));
            self_update::spawn_cleanup(exe.clone());
            let mut updater = SelfUpdater::new(exe);
            updater.start_check(false);
            Ok(Box::new(LauncherApp {
                watcher: ScanWatcher::new(),
                settings,
                emulator: demo_tab(),
                larp: LarpPage::new(),
                vodka: VodkaPage::new(),
                darner: PortPage::new(PortId::Darner),
                larp_amd: PortPage::new(PortId::LarpAmd),
                minixs: PortPage::new(PortId::MiniXs),
                updater,
                popup: PopupState::default(),
            }))
        }),
    )
}

/// The tab the window opens on: larp, except that a debug build can be asked
/// for another one with `EMU_LAUNCHER_DEMO_TAB=vodka` (to look at that page
/// without clicking; a tab that cannot be used on this card is put back on
/// larp by the top bar). It does not exist in a release build.
fn demo_tab() -> Emulator {
    #[cfg(debug_assertions)]
    {
        demo_tab_from(std::env::var("EMU_LAUNCHER_DEMO_TAB").ok().as_deref())
    }
    #[cfg(not(debug_assertions))]
    {
        Emulator::default()
    }
}

/// What `EMU_LAUNCHER_DEMO_TAB` asks for (an emulator's name, any case;
/// anything else is larp).
#[cfg(debug_assertions)]
fn demo_tab_from(value: Option<&str>) -> Emulator {
    Emulator::ALL
        .into_iter()
        .find(|emulator| value.is_some_and(|v| v.trim().eq_ignore_ascii_case(emulator.name())))
        .unwrap_or_default()
}

/// A debug build can fake an available update to show its pop-up:
/// `EMU_LAUNCHER_DEMO_POPUP=launcher` or `=larp`. Memory only, nothing is
/// written or downloaded. It does not exist in a release build.
#[cfg(debug_assertions)]
fn demo_popup(
    updater: &mut SelfUpdater,
    install: &mut larp_install::InstallState,
    settings: &Settings,
) {
    let kind = std::env::var("EMU_LAUNCHER_DEMO_POPUP").ok();
    fake_update(kind.as_deref(), updater, install, settings);
}

/// What `EMU_LAUNCHER_DEMO_POPUP` asks for (`launcher` or `larp`; anything
/// else does nothing).
#[cfg(debug_assertions)]
fn fake_update(
    kind: Option<&str>,
    updater: &mut SelfUpdater,
    install: &mut larp_install::InstallState,
    settings: &Settings,
) {
    use emu_launcher::larp_release::{Installed, ReleaseInfo, ReleaseNote, ShaderCache, Source};
    match kind {
        Some("launcher") => {
            updater.available = Some(self_update::LauncherRelease {
                tag: "v0.4.0".to_string(),
                html_url: "https://example.invalid/release".to_string(),
                size: 13_200_000,
                url: String::new(),
                sha256: String::new(),
            });
        }
        Some("larp") => {
            let flavor = install.flavor(settings);
            install.installed = Some(Installed {
                tag: "v1.2.0".to_string(),
                build: flavor,
                asset: String::new(),
                sha256: String::new(),
                installed_at: 0,
            });
            install.latest = Some(ReleaseInfo {
                tag: "v1.2.1".to_string(),
                name: "v1.2.1".to_string(),
                flavor,
                prerelease: false,
                published_at: "2026-12-05T10:00:00Z".to_string(),
                html_url: "https://example.invalid/release".to_string(),
                asset_name: "larp-v1.2.1-windows-FULL.zip".to_string(),
                size: 121_000_000,
                url: String::new(),
                source: Source::GitHub,
                sha256: String::new(),
                history: vec![
                    ReleaseNote {
                        tag: "v1.2.1".to_string(),
                        shader: Some(ShaderCache::Full),
                    },
                    ReleaseNote {
                        tag: "v1.2.0".to_string(),
                        shader: Some(ShaderCache::Full),
                    },
                ],
            });
        }
        _ => {}
    }
}

struct LauncherApp {
    watcher: ScanWatcher,
    settings: Settings,
    /// The emulator tab showing.
    emulator: Emulator,
    larp: LarpPage,
    vodka: VodkaPage,
    darner: PortPage,
    larp_amd: PortPage,
    minixs: PortPage,
    /// The launcher's own update (check, button, download, restart).
    updater: SelfUpdater,
    /// The "update available" pop-up (the launcher's, then larp's).
    popup: PopupState,
}

impl LauncherApp {
    /// Writes the settings back; a failed write is not fatal, the run goes
    /// on with what is in memory.
    fn persist(&self) {
        if let Err(err) = self.settings.save() {
            eprintln!("emu launcher: saving the settings failed: {err:#}");
        }
    }
}

impl eframe::App for LauncherApp {
    /// Closing the window while larp is being built stops the build (its
    /// whole process tree), so no cargo is left running behind it; a VODKA
    /// install that is still downloading is cancelled the same way.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.larp.on_exit();
        self.vodka.on_exit();
        self.darner.on_exit();
        self.larp_amd.on_exit();
        self.minixs.on_exit();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let changed = self.watcher.poll();
        let scanning = matches!(self.watcher.state(), ScanState::Scanning);
        if changed || scanning {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
        let adapters = match self.watcher.state() {
            ScanState::Ready(adapters) => adapters.clone(),
            ScanState::Scanning => Vec::new(),
        };
        // Background work of every emulator is collected each frame,
        // whichever tab shows.
        let mut save = self.larp.tick(ui.ctx(), &mut self.settings);
        save |= self.vodka.tick(ui.ctx(), &mut self.settings);
        save |= self.darner.tick(ui.ctx(), &mut self.settings);
        save |= self.larp_amd.tick(ui.ctx(), &mut self.settings);
        save |= self.minixs.tick(ui.ctx(), &mut self.settings);
        if self.updater.tick() && self.updater.restart_into_new() {
            // The new exe is in place and started: this window is done.
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if self.updater.busy() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(200));
        }
        let gpu = emulators::gpu_label(&adapters, scanning);
        // Which tabs can be used on this card (VODKA: NVIDIA's alone); the
        // top bar greys the others out and puts an active one back on larp.
        let availability = emulators::availabilities(&self.settings, &adapters, scanning);
        egui::Panel::top("emulators")
            .frame(emulators::panel_frame())
            .show_separator_line(false)
            .show(ui, |ui| {
                emulators::top_bar(
                    ui,
                    &mut self.emulator,
                    &gpu,
                    &mut self.updater,
                    &availability,
                );
            });
        match self.emulator {
            Emulator::Larp => {
                save |= self.larp.show(ui, &mut self.settings, &adapters, !scanning);
            }
            Emulator::Vodka => {
                save |= self
                    .vodka
                    .show(ui, &mut self.settings, &adapters, !scanning);
            }
            Emulator::Darner => {
                save |= self
                    .darner
                    .show(ui, &mut self.settings, &adapters, !scanning);
            }
            Emulator::LarpAmd => {
                save |= self
                    .larp_amd
                    .show(ui, &mut self.settings, &adapters, !scanning);
            }
            Emulator::MiniXs => {
                save |= self
                    .minixs
                    .show(ui, &mut self.settings, &adapters, !scanning);
            }
        }
        // The update pop-up, over everything: the launcher's first, then
        // larp's; never while a launch runs.
        let launch_active = self.larp.launch_active()
            || self.vodka.launch_active()
            || self.darner.launch_active()
            || self.larp_amd.launch_active()
            || self.minixs.launch_active();
        #[cfg(debug_assertions)]
        demo_popup(
            &mut self.updater,
            &mut self.larp.setup.install,
            &self.settings,
        );
        save |= update_popup::show(
            ui.ctx(),
            &mut self.popup,
            &mut self.settings,
            &mut self.updater,
            &mut self.larp.setup.install,
            launch_active,
        );
        if save {
            self.persist();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(args: &[&str]) -> Mode {
        parse_mode(args.iter().map(|arg| arg.to_string()))
    }

    #[test]
    fn the_switches_pick_the_headless_modes_and_anything_else_the_window() {
        assert_eq!(mode(&[]), Mode::Gui);
        assert_eq!(mode(&["--update"]), Mode::Update);
        assert_eq!(mode(&["--setup-larp"]), Mode::SetupLarp);
        assert_eq!(
            mode(&["--setup-larp", "--update"]),
            Mode::SetupLarp,
            "the first wins"
        );
        assert_eq!(mode(&["--update", "--setup-larp"]), Mode::Update);
        assert_eq!(mode(&["--verbose", "--update"]), Mode::Update);
        // Unknown arguments, near misses and case variants start the window.
        for args in [
            &["--help"][..],
            &["update"],
            &["--updates"],
            &["--UPDATE"],
            &["--setup"],
            &["-update"],
            &[""],
            &["--update=1"],
        ] {
            assert_eq!(mode(args), Mode::Gui, "{args:?}");
        }
    }

    #[test]
    fn the_embedded_window_icon_decodes_to_256_square_rgba() {
        let icon = app_icon();
        assert_eq!((icon.width, icon.height), (256, 256));
        assert_eq!(icon.rgba.len(), 256 * 256 * 4);
    }

    #[cfg(debug_assertions)]
    #[test]
    fn the_demo_tab_switch_names_an_emulator_and_anything_else_is_larp() {
        assert_eq!(demo_tab_from(None), Emulator::Larp);
        assert_eq!(demo_tab_from(Some("")), Emulator::Larp);
        assert_eq!(demo_tab_from(Some("nope")), Emulator::Larp);
        assert_eq!(demo_tab_from(Some("larp")), Emulator::Larp);
        assert_eq!(demo_tab_from(Some("vodka")), Emulator::Vodka);
        assert_eq!(demo_tab_from(Some(" VODKA ")), Emulator::Vodka);
        assert_eq!(demo_tab_from(Some("darner")), Emulator::Darner);
        assert_eq!(demo_tab_from(Some("larp-amd")), Emulator::LarpAmd);
        assert_eq!(demo_tab_from(Some("minixs")), Emulator::MiniXs);
        // Without the variable a start is on larp.
        if std::env::var_os("EMU_LAUNCHER_DEMO_TAB").is_none() {
            assert_eq!(demo_tab(), Emulator::Larp);
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn the_demo_switch_fakes_an_update_only_for_a_known_kind() {
        let settings = Settings::default();
        let fresh = || {
            (
                SelfUpdater::new(PathBuf::from("emu-launcher.exe")),
                larp_install::InstallState::default(),
            )
        };
        let (mut updater, mut install) = fresh();
        fake_update(None, &mut updater, &mut install, &settings);
        fake_update(Some("nonsense"), &mut updater, &mut install, &settings);
        assert!(updater.available.is_none());
        assert!(update_popup::larp_offer(&install, &settings).is_none());
        let (mut updater, mut install) = fresh();
        fake_update(Some("launcher"), &mut updater, &mut install, &settings);
        assert_eq!(
            updater.available.as_ref().map(|r| r.tag.as_str()),
            Some("v0.4.0")
        );
        assert!(update_popup::larp_offer(&install, &settings).is_none());
        let (mut updater, mut install) = fresh();
        fake_update(Some("larp"), &mut updater, &mut install, &settings);
        assert!(updater.available.is_none());
        let offer = update_popup::larp_offer(&install, &settings).map(|r| r.tag.clone());
        assert_eq!(offer.as_deref(), Some("v1.2.1"));
    }
}
