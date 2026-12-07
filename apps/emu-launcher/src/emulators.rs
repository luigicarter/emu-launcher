//! The emulators the launcher knows, as the tabs of its top bar. Adding one
//! means adding a variant here and a page module that draws it (see
//! [`crate::larp_page`] for larp's).

use eframe::egui;

use crate::gpu::{self, AdapterInfo};
use crate::self_update::{self, SelfUpdater};
use crate::style;

/// One emulator: a tab of the top bar and a page of its own.
///
/// The saves contract: every translation layer is pointed at the game's one
/// shared save folder, so switching layers (or larp builds) keeps the same
/// progress. larp is pointed at it with `LARP_DATA_DIR`, which every launch
/// sets to larp's standard folder, `%LOCALAPPDATA%\larp\data`
/// ([`crate::settings::shared_saves_dir`]); before a launch with another
/// runner than the last one the saves are backed up ([`crate::saves`]). A
/// future layer with a different save format needs its own mapping onto that
/// folder (or its own backup rule); it must not keep a private copy.
///
/// Each translation layer can also have its own first-launch setup step, run
/// before its first launch (larp: NVIDIA's shader heap driver profile, see
/// [`crate::larp_nv_profile`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Emulator {
    /// larp, the compatibility layer for one Xbox PC title.
    #[default]
    Larp,
}

impl Emulator {
    /// Every emulator, in tab order.
    pub const ALL: [Emulator; 1] = [Emulator::Larp];

    /// The tab's name (also the folder name under `logs\`).
    pub fn name(self) -> &'static str {
        match self {
            Emulator::Larp => "larp",
        }
    }
}

/// The GPU the launcher would use, for the top bar: `Detecting GPU…` while
/// the scan runs, else the recommended adapter and its video memory.
pub fn gpu_label(adapters: &[AdapterInfo], scanning: bool) -> String {
    if scanning {
        return "Detecting GPU…".to_string();
    }
    match gpu::pick_recommended(adapters).and_then(|index| adapters.get(index)) {
        Some(card) => format!(
            "{} · {}",
            card.name,
            gpu::vram_gb_string(card.dedicated_vram_bytes)
        ),
        None => "No GPU found".to_string(),
    }
}

/// The top bar: "emu launcher" and one pill per emulator on the left; on the
/// right the active GPU as a chip, the launcher's version menu and, when a
/// newer launcher exists, its update button. The panel around it is
/// [`panel_frame`]; a line under it carries the update's notes and errors.
pub fn top_bar(ui: &mut egui::Ui, active: &mut Emulator, gpu: &str, updater: &mut SelfUpdater) {
    ui.horizontal(|ui| {
        ui.set_min_height(32.0);
        ui.add(
            egui::Label::new(style::semibold(ui, "emu launcher", 16.0).color(style::TEXT))
                .selectable(false),
        );
        ui.add_space(8.0);
        for emulator in Emulator::ALL {
            if style::pill(ui, emulator.name(), *active == emulator).clicked() {
                *active = emulator;
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // Right to left: the update button sits furthest right, then the
            // version, then the GPU.
            self_update::top_bar_controls(ui, updater);
            style::chip_with(ui, Some(style::glyph::DISPLAY), gpu, style::Tone::Muted);
        });
    });
    self_update::note_line(ui, updater);
}

/// The frame of the top bar: its own fill, a little taller than its content,
/// no separator line under it.
pub fn panel_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(style::BAR)
        .inner_margin(egui::Margin::symmetric(style::WINDOW_MARGIN, 10))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(name: &str, vram: u64, hardware: bool) -> AdapterInfo {
        AdapterInfo {
            name: name.into(),
            vendor_id: 0x1002,
            device_id: 1,
            dedicated_vram_bytes: vram,
            luid: 1,
            is_hardware: hardware,
            sm66: true,
            mesh_shaders: true,
            note: String::new(),
        }
    }

    #[test]
    fn the_registry_lists_larp_first() {
        assert_eq!(Emulator::ALL, [Emulator::Larp]);
        assert_eq!(Emulator::default(), Emulator::Larp);
        assert_eq!(Emulator::Larp.name(), "larp");
    }

    #[test]
    fn the_gpu_label_says_what_is_known() {
        assert_eq!(gpu_label(&[], true), "Detecting GPU…");
        assert_eq!(gpu_label(&[], false), "No GPU found");
        let cards = [
            card("Microsoft Basic Render Driver", 0, false),
            card("AMD Radeon RX 9070 XT", 16 << 30, true),
        ];
        assert_eq!(gpu_label(&cards, false), "AMD Radeon RX 9070 XT · 16 GB");
        assert_eq!(gpu_label(&cards, true), "Detecting GPU…");
    }

    #[test]
    fn the_top_bar_draws_the_emulator_tab_and_the_gpu() {
        let ctx = egui::Context::default();
        let mut active = Emulator::default();
        let mut updater = SelfUpdater::new(std::path::PathBuf::from(r"D:\Tools\emu-launcher.exe"));
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            top_bar(
                ui,
                &mut active,
                "AMD Radeon RX 9070 XT · 16 GB",
                &mut updater,
            );
        });
        output.textures_delta.clear();
        let mut texts = Vec::new();
        fn collect(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(text) => out.push(text.galley.text().to_string()),
                egui::epaint::Shape::Vec(shapes) => {
                    shapes.iter().for_each(|shape| collect(shape, out))
                }
                _ => {}
            }
        }
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut texts);
        }
        assert!(texts.iter().any(|t| t == "larp"), "{texts:?}");
        assert!(
            texts.iter().any(|t| t == "AMD Radeon RX 9070 XT · 16 GB"),
            "{texts:?}"
        );
        assert_eq!(active, Emulator::Larp);
    }
}
