//! emu launcher: one standalone window for launching emulators, in plain dark
//! mode. The top bar has a tab per emulator (larp today) and the active GPU;
//! larp's page has three sub-tabs, Launch, Setup and Settings.

use eframe::egui;

use emu_launcher::emulators::{self, Emulator};
use emu_launcher::gpu::{ScanState, ScanWatcher};
use emu_launcher::larp_install;
use emu_launcher::larp_page::LarpPage;
use emu_launcher::larp_update;
use emu_launcher::settings::{self, Settings};
use emu_launcher::style;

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
        data_source: larp_install::earlier_data_dir(),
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

fn main() -> Result<(), eframe::Error> {
    if std::env::args().skip(1).any(|arg| arg == "--setup-larp") {
        std::process::exit(setup_larp());
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("emu launcher")
            .with_inner_size([780.0, 860.0])
            .with_min_inner_size([560.0, 520.0]),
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
            Ok(Box::new(LauncherApp {
                watcher: ScanWatcher::new(),
                settings,
                emulator: Emulator::default(),
                larp: LarpPage::new(),
            }))
        }),
    )
}

struct LauncherApp {
    watcher: ScanWatcher,
    settings: Settings,
    /// The emulator tab showing.
    emulator: Emulator,
    larp: LarpPage,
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
    /// whole process tree), so no cargo is left running behind it.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.larp.on_exit();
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
        let gpu = emulators::gpu_label(&adapters, scanning);
        egui::Panel::top("emulators").show(ui, |ui| {
            emulators::top_bar(ui, &mut self.emulator, &gpu);
        });
        match self.emulator {
            Emulator::Larp => {
                save |= self.larp.show(ui, &mut self.settings, &adapters, !scanning);
            }
        }
        if save {
            self.persist();
        }
    }
}
