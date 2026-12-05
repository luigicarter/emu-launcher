//! The larp-only pieces both launchers draw: the three path rows (game
//! folder, game exe, larp.exe) and larp's start-up options. The windows
//! keep the dialogs and the persisting; these functions only draw, and say
//! what was clicked or changed.

use eframe::egui;

use super::larp_ini::{IniSession, LarpIni, POLL_EVERY, running_larp_images};
use super::{
    GpuVendor, LarpDisplay, LarpFpsCap, LarpFrameGen, LarpOptions, LarpProfile, LarpReflex,
    LarpTextures, LarpUpscaler, LarpUpscalerQuality, Settings, truncate_middle,
};
use crate::gpu::AdapterInfo;
use crate::style::{self, Tone};

/// What a click in [`path_rows`] asks the window to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathAction {
    /// Browse for the game folder (a folder dialog).
    BrowseGameDir,
    /// Browse for the game exe (an exe dialog, starting in the game folder).
    BrowseGameExe,
    /// "Auto": forget the explicit game exe, the folder's own is used.
    ClearGameExe,
    /// Browse for larp.exe (an exe dialog).
    BrowseLarpExe,
    /// "Auto": forget the chosen larp.exe, the standard place is used.
    ClearLarpExe,
}

/// The "Game folder" row's text: the folder, or "not set".
pub fn game_dir_text(settings: &Settings) -> (String, Tone) {
    match &settings.game_dir {
        Some(dir) => (dir.display().to_string(), Tone::Normal),
        None => ("not set".to_string(), Tone::Muted),
    }
}

/// The "Game exe" row's text: the explicit exe; else, muted, the one found
/// in the game folder as "auto: …"; else "not found". An explicit exe that
/// is gone is shown as missing (the launch then uses the folder's).
pub fn game_exe_text(settings: &Settings) -> (String, Tone) {
    match &settings.game_exe {
        Some(exe) if exe.is_file() => (exe.display().to_string(), Tone::Normal),
        Some(exe) => (format!("{} (missing)", exe.display()), Tone::Bad),
        None => match settings.auto_game_exe() {
            Some(auto) => (format!("auto: {}", auto.display()), Tone::Muted),
            None => ("not found".to_string(), Tone::Bad),
        },
    }
}

/// The "larp.exe" row's text: the file in use, or "not found".
pub fn larp_exe_text(settings: &Settings) -> (String, Tone) {
    match settings.resolved_larp_exe() {
        Some(exe) => (exe.display().to_string(), Tone::Muted),
        None => ("not found".to_string(), Tone::Bad),
    }
}

/// One path row: its label, text, and what its buttons do.
struct Row {
    label: &'static str,
    text: String,
    tone: Tone,
    browse: PathAction,
    /// The "Auto" button, shown only when something explicit is set.
    clear: Option<PathAction>,
}

fn rows(settings: &Settings) -> [Row; 3] {
    let (dir, dir_tone) = game_dir_text(settings);
    let (exe, exe_tone) = game_exe_text(settings);
    let (larp, larp_tone) = larp_exe_text(settings);
    [
        Row {
            label: "Game folder",
            text: dir,
            tone: dir_tone,
            browse: PathAction::BrowseGameDir,
            clear: None,
        },
        Row {
            label: "Game exe",
            text: exe,
            tone: exe_tone,
            browse: PathAction::BrowseGameExe,
            clear: settings
                .game_exe
                .is_some()
                .then_some(PathAction::ClearGameExe),
        },
        Row {
            label: "larp.exe",
            text: larp,
            tone: larp_tone,
            browse: PathAction::BrowseLarpExe,
            clear: settings
                .larp_exe
                .is_some()
                .then_some(PathAction::ClearLarpExe),
        },
    ]
}

/// Draws the three path rows — "Game folder", "Game exe", "larp.exe" — each
/// with a Browse… button (and an Auto button where something explicit is
/// set). `compact` is for the narrow window: shorter paths, small buttons.
/// Returns what was clicked, if anything.
pub fn path_rows(ui: &mut egui::Ui, settings: &Settings, compact: bool) -> Option<PathAction> {
    let max = if compact { 26 } else { 52 };
    let mut action = None;
    egui::Grid::new("larp-paths")
        .num_columns(3)
        .spacing([12.0, 7.0])
        .show(ui, |ui| {
            for row in rows(settings) {
                ui.label(
                    egui::RichText::new(row.label)
                        .size(12.0)
                        .color(style::muted(ui)),
                );
                ui.label(
                    egui::RichText::new(truncate_middle(&row.text, max))
                        .size(11.5)
                        .color(row.tone.color(ui)),
                )
                .on_hover_text(&row.text);
                ui.horizontal(|ui| {
                    let button = |ui: &mut egui::Ui, text: &str| {
                        if compact {
                            ui.small_button(text).clicked()
                        } else {
                            ui.button(text).clicked()
                        }
                    };
                    if button(ui, "Browse…") {
                        action = Some(row.browse);
                    }
                    if let Some(clear) = row.clear
                        && button(ui, "Auto")
                    {
                        action = Some(clear);
                    }
                });
                ui.end_row();
            }
        });
    action
}

/// The choices to show: all, less those `offer` declines — but the current
/// one is always there, so a saved choice never vanishes.
fn offered<T: Copy + PartialEq>(choices: &[T], current: T, offer: impl Fn(T) -> bool) -> Vec<T> {
    choices
        .iter()
        .copied()
        .filter(|choice| *choice == current || offer(*choice))
        .collect()
}

/// One option as a row of selectable labels, or — `as_combo` — a ComboBox.
/// Returns whether the choice changed.
fn choice<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id: &str,
    as_combo: bool,
    current: &mut T,
    shown: &[T],
    label: impl Fn(T) -> &'static str,
) -> bool {
    let mut changed = false;
    if as_combo {
        egui::ComboBox::from_id_salt(id)
            .selected_text(label(*current))
            .show_ui(ui, |ui| {
                for &candidate in shown {
                    if ui
                        .selectable_label(*current == candidate, label(candidate))
                        .clicked()
                        && *current != candidate
                    {
                        *current = candidate;
                        changed = true;
                    }
                }
            });
    } else {
        ui.horizontal(|ui| {
            for &candidate in shown {
                if ui
                    .selectable_label(*current == candidate, label(candidate))
                    .clicked()
                    && *current != candidate
                {
                    *current = candidate;
                    changed = true;
                }
            }
        });
    }
    changed
}

/// Whether the NVIDIA-only choices (DLSS, 3x/4x frame generation, Reflex)
/// apply: on an NVIDIA card always, on an AMD card never, otherwise (another
/// make, or the card not known yet) when a detected hardware adapter is
/// NVIDIA's (`nvidia`: `None` while the GPUs are still being detected).
pub fn nvidia_choices_apply(vendor: Option<GpuVendor>, nvidia: Option<bool>) -> bool {
    match vendor {
        Some(GpuVendor::Nvidia) => true,
        Some(GpuVendor::Amd) => false,
        Some(GpuVendor::Other) | None => nvidia == Some(true),
    }
}

/// The orange note under a saved choice that needs an NVIDIA card the launch
/// does not have; `nvidia` says whether any NVIDIA card was detected.
fn nvidia_note(ui: &mut egui::Ui, label: &str, nvidia: Option<bool>) {
    let why = if nvidia == Some(false) {
        "none was detected"
    } else {
        "the card in use is not one"
    };
    let color = style::warn(ui);
    ui.label(
        egui::RichText::new(format!("{label} needs an NVIDIA card; {why}."))
            .size(10.5)
            .color(color),
    );
}

/// The Graphics card's heading: the card the launch uses, once known.
pub fn graphics_heading(card: Option<&AdapterInfo>) -> String {
    match card {
        Some(card) => format!("Graphics — {}", card.name),
        None => "Graphics".to_string(),
    }
}

/// Under the NVIDIA view: larp's shader-heap fix for 'device removed'.
pub const NVIDIA_PROFILE_NOTE: &str = "NVIDIA: if the game crashes with 'device removed', run larp.exe nv-profile --mb 2048 once from an administrator PowerShell (larp's shader-heap fix).";

/// What the options card says about where the settings live.
pub const OPTIONS_NOTE: &str =
    "These are larp's own settings (the same as its F10 menu) and are saved in its settings.ini.";

/// The muted note while larp.exe runs: the rows are shown, not editable.
pub const RUNNING_NOTE: &str = "Change these in-game with F10 while playing";

/// The muted note while larp has not made its settings file yet.
pub const NO_FILE_NOTE: &str = "Launch the game once so larp creates its settings file.";

/// What the options card knows of larp's settings file.
#[derive(Clone, Copy, Default)]
pub struct IniView<'a> {
    /// The parsed settings.ini; `None` while larp has not made it.
    pub ini: Option<&'a LarpIni>,
    /// larp.exe is running: the file is not written.
    pub larp_running: bool,
}

impl IniView<'_> {
    /// Whether the settings.ini rows can be edited.
    pub fn editable(&self) -> bool {
        self.ini.is_some() && !self.larp_running
    }
}

/// `options` with the six settings.ini options (frame rate, upscaler and its
/// quality, frame generation, Reflex, textures) taken from the file when it
/// holds them (a value larp lists), else from the launcher's own fields.
pub fn effective(options: &LarpOptions, ini: Option<&LarpIni>) -> LarpOptions {
    let Some(ini) = ini else {
        return *options;
    };
    let mut view = *options;
    if let Some(value) = ini.get("frame_rate").and_then(LarpFpsCap::from_ini) {
        view.fps_cap = value;
    }
    if let Some(value) = ini.get("upscaler").and_then(LarpUpscaler::from_ini) {
        view.upscaler = value;
    }
    if let Some(value) = ini
        .get("upscaler_mode")
        .and_then(LarpUpscalerQuality::from_ini)
    {
        view.upscaler_quality = value;
    }
    if let Some(value) = ini.get("frame_generation").and_then(LarpFrameGen::from_ini) {
        view.frame_generation = value;
    }
    if let Some(value) = ini.get("reflex").and_then(LarpReflex::from_ini) {
        view.reflex = value;
    }
    if let Some(value) = ini.get("texture_detail").and_then(LarpTextures::from_ini) {
        view.textures = value;
    }
    view
}

/// The settings.ini writes that turn the view `before` into `after`: one
/// `(key, value)` for each of the six options that differ.
pub fn ini_edits(before: &LarpOptions, after: &LarpOptions) -> Vec<(&'static str, String)> {
    let mut edits = Vec::new();
    if before.fps_cap != after.fps_cap {
        edits.push(("frame_rate", after.fps_cap.ini_value().to_string()));
    }
    if before.upscaler != after.upscaler {
        edits.push(("upscaler", after.upscaler.ini_value().to_string()));
    }
    if before.upscaler_quality != after.upscaler_quality {
        edits.push((
            "upscaler_mode",
            after.upscaler_quality.ini_value().to_string(),
        ));
    }
    if before.frame_generation != after.frame_generation {
        edits.push((
            "frame_generation",
            after.frame_generation.ini_value().to_string(),
        ));
    }
    if before.reflex != after.reflex {
        edits.push(("reflex", after.reflex.ini_value().to_string()));
    }
    if before.textures != after.textures {
        edits.push(("texture_detail", after.textures.ini_value().to_string()));
    }
    edits
}

/// Which group of rows [`options`] draws: the Graphics rows (display, frame
/// rate, upscaler, frame generation, Reflex) or the Memory rows (profile,
/// textures, quiet logs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Graphics,
    Memory,
}

/// What a pass of [`options`] changed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Edits {
    /// A launcher-owned option changed (display, profile, quiet logs): save
    /// settings.toml.
    pub launcher: bool,
    /// Writes for larp's settings.ini.
    pub ini: Vec<(&'static str, String)>,
}

/// Draws larp's options. Display, the profile and quiet logs are the
/// launcher's (`options`); the frame rate, upscaler and its quality, frame
/// generation, Reflex and textures are larp's own settings and show the value
/// in `file`, with their changes returned as writes for it. They are
/// disabled (with a note) while larp.exe runs or while there is no file.
/// `vendor` is the make of the card the launch uses (`None` while the GPUs
/// are still being detected or none was found); `nvidia` is whether a
/// detected hardware adapter is NVIDIA's (`None` while detecting). AMD view:
/// Auto (FSR) / FSR / Off and frame generation up to 2x. NVIDIA view: DLSS,
/// 3x/4x and a Reflex row, and a note on larp's shader-heap fix. Any other
/// make or an unknown one: the generic set, DLSS and 3x/4x only with an
/// NVIDIA adapter detected somewhere. A saved choice that does not apply
/// stays shown, selected, with an orange note. `compact` is for the narrow
/// window: every option a ComboBox. Below them the Memory group (common to
/// every make): profile, textures and the quiet-logs switch.
pub fn options(
    ui: &mut egui::Ui,
    options: &mut LarpOptions,
    file: IniView<'_>,
    vendor: Option<GpuVendor>,
    nvidia: Option<bool>,
    compact: bool,
    part: Part,
) -> Edits {
    let mut changed = false;
    let muted = style::muted(ui);
    let before = effective(options, file.ini);
    let mut view = before;
    let editable = file.editable();
    let nvidia_ok = nvidia_choices_apply(vendor, nvidia);
    // The orange notes wait until the scan is done.
    let note = nvidia.is_some() && !nvidia_ok;
    egui::Grid::new(("larp-options", part == Part::Graphics))
        .num_columns(2)
        .spacing([12.0, 7.0])
        .show(ui, |ui| {
            let label = |text: &str| {
                egui::RichText::new(text.to_string())
                    .size(12.0)
                    .color(muted)
            };

            if part == Part::Graphics {
                ui.label(label("Display"));
                changed |= choice(
                    ui,
                    "larp-display",
                    compact,
                    &mut options.display,
                    &LarpDisplay::ALL,
                    LarpDisplay::label,
                );
                ui.end_row();

                ui.label(label("FPS cap"));
                ui.add_enabled_ui(editable, |ui| {
                    choice(
                        ui,
                        "larp-fps",
                        compact,
                        &mut view.fps_cap,
                        &LarpFpsCap::ALL,
                        LarpFpsCap::label,
                    )
                });
                ui.end_row();

                ui.label(label("Upscaler"));
                ui.vertical(|ui| {
                    let shown = offered(&LarpUpscaler::ALL, view.upscaler, |choice| {
                        !choice.needs_nvidia() || nvidia_ok
                    });
                    // Long labels: always a ComboBox.
                    ui.add_enabled_ui(editable, |ui| {
                        choice(
                            ui,
                            "larp-upscaler",
                            true,
                            &mut view.upscaler,
                            &shown,
                            |choice| choice.label_on(vendor),
                        )
                    });
                    if note && view.upscaler.needs_nvidia() {
                        nvidia_note(ui, view.upscaler.label(), nvidia);
                    }
                });
                ui.end_row();

                if view.upscaler != LarpUpscaler::Off {
                    ui.label(label("Upscaler quality"));
                    ui.add_enabled_ui(editable, |ui| {
                        choice(
                            ui,
                            "larp-quality",
                            true,
                            &mut view.upscaler_quality,
                            &LarpUpscalerQuality::ALL,
                            LarpUpscalerQuality::label,
                        )
                    });
                    ui.end_row();
                }

                ui.label(label("Frame generation"));
                ui.vertical(|ui| {
                    let shown = offered(&LarpFrameGen::ALL, view.frame_generation, |choice| {
                        !choice.needs_nvidia() || nvidia_ok
                    });
                    ui.add_enabled_ui(editable, |ui| {
                        choice(
                            ui,
                            "larp-framegen",
                            compact,
                            &mut view.frame_generation,
                            &shown,
                            LarpFrameGen::label,
                        )
                    });
                    if note && view.frame_generation.needs_nvidia() {
                        nvidia_note(ui, view.frame_generation.label(), nvidia);
                    }
                });
                ui.end_row();

                // Reflex is NVIDIA's: its row shows on an NVIDIA card, and on
                // any other while a choice is saved (with the note).
                if vendor == Some(GpuVendor::Nvidia) || view.reflex != LarpReflex::GameDefault {
                    ui.label(label("Reflex"));
                    ui.vertical(|ui| {
                        ui.add_enabled_ui(editable, |ui| {
                            choice(
                                ui,
                                "larp-reflex",
                                compact,
                                &mut view.reflex,
                                &LarpReflex::ALL,
                                LarpReflex::label,
                            )
                        });
                        if note && view.reflex != LarpReflex::GameDefault {
                            nvidia_note(ui, "Reflex", nvidia);
                        }
                    });
                    ui.end_row();
                }
            }
            // The Memory group: larp's profile, the textures preset, then
            // the quiet-logs switch.
            if part == Part::Memory {
                ui.label(label("Profile"));
                changed |= choice(
                    ui,
                    "larp-profile",
                    true,
                    &mut options.profile,
                    &LarpProfile::ALL,
                    LarpProfile::label,
                );
                ui.end_row();

                ui.label(label("Textures"));
                ui.vertical(|ui| {
                    ui.add_enabled_ui(editable, |ui| {
                        choice(
                            ui,
                            "larp-textures",
                            true,
                            &mut view.textures,
                            &LarpTextures::ALL,
                            LarpTextures::label,
                        )
                    });
                    hint(ui, TEXTURES_HINT);
                });
                ui.end_row();

                ui.label("");
                ui.vertical(|ui| {
                    changed |= ui.checkbox(&mut options.quiet_logs, "Quiet logs").changed();
                    hint(ui, QUIET_LOGS_HINT);
                });
                ui.end_row();
            }
        });
    if part == Part::Graphics {
        hint(ui, OPTIONS_NOTE);
        if file.ini.is_none() {
            hint(ui, NO_FILE_NOTE);
        } else if file.larp_running {
            hint(ui, RUNNING_NOTE);
        }
        if vendor == Some(GpuVendor::Nvidia) {
            hint(ui, NVIDIA_PROFILE_NOTE);
        }
    }
    Edits {
        launcher: changed,
        ini: if editable {
            ini_edits(&before, &view)
        } else {
            Vec::new()
        },
    }
}

/// The Graphics options with larp's settings file behind them: moves the
/// launcher's saved values into the file once it can (see
/// [`IniSession::tick`]), draws the options, and writes each change to the
/// file. `child_running` is whether the launcher's own larp child runs.
/// Returns whether settings.toml has to be saved.
pub fn graphics_options(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    session: &mut IniSession,
    child_running: bool,
    vendor: Option<GpuVendor>,
    nvidia: Option<bool>,
    part: Part,
) -> bool {
    let mut save = session.tick(
        std::time::Instant::now(),
        settings,
        child_running,
        &running_larp_images,
    );
    ui.ctx().request_repaint_after(POLL_EVERY);
    let file = IniView {
        ini: session.ini(),
        larp_running: session.busy(),
    };
    let edits = options(ui, &mut settings.larp, file, vendor, nvidia, false, part);
    save |= edits.launcher;
    if !edits.ini.is_empty() {
        let writes: Vec<(&str, String)> = edits
            .ini
            .iter()
            .map(|(key, value)| (*key, value.clone()))
            .collect();
        if let Err(error) = session.set_many(&writes) {
            session.error = Some(error.to_string());
        }
    }
    if let Some(error) = &session.error {
        let color = style::error(ui);
        ui.label(
            egui::RichText::new(format!("settings.ini: {error}"))
                .size(10.5)
                .color(color),
        );
    }
    save
}

/// The muted small print under a Memory option; it wraps.
fn hint(ui: &mut egui::Ui, text: &str) {
    let color = style::muted(ui);
    ui.add(egui::Label::new(egui::RichText::new(text).size(10.5).color(color)).wrap());
}

/// What the Textures row says.
pub const TEXTURES_HINT: &str =
    "Optimized: less VRAM, slightly softer textures, for when the card's memory fills.";
/// What the Quiet logs row says.
pub const QUIET_LOGS_HINT: &str = "Only warnings and errors in the launch log.";

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// The game folder row: the folder, or "not set".
    #[test]
    fn the_game_folder_row_shows_the_folder_or_not_set() {
        let mut settings = Settings::default();
        assert_eq!(
            game_dir_text(&settings),
            ("not set".to_string(), Tone::Muted)
        );
        settings.game_dir = Some(PathBuf::from(r"D:\Games\Example"));
        assert_eq!(
            game_dir_text(&settings),
            (r"D:\Games\Example".to_string(), Tone::Normal)
        );
    }

    /// The game exe row: explicit; else muted "auto: <found>"; else pink
    /// "not found"; an explicit exe that is gone says so.
    #[test]
    fn the_game_exe_row_shows_explicit_auto_or_not_found() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let folder = dir.path().join("Game");
        std::fs::create_dir_all(&folder).expect("the folder");
        let auto = folder.join("game_scarlett_master.exe");
        std::fs::write(&auto, b"MZ").expect("the title");
        let explicit = dir.path().join("elsewhere.exe");
        std::fs::write(&explicit, b"MZ").expect("an exe");

        let mut settings = Settings::default();
        assert_eq!(
            game_exe_text(&settings),
            ("not found".to_string(), Tone::Bad)
        );
        settings.game_dir = Some(folder);
        assert_eq!(
            game_exe_text(&settings),
            (format!("auto: {}", auto.display()), Tone::Muted)
        );
        settings.game_exe = Some(explicit.clone());
        assert_eq!(
            game_exe_text(&settings),
            (explicit.display().to_string(), Tone::Normal)
        );
        let gone = dir.path().join("gone.exe");
        settings.game_exe = Some(gone.clone());
        assert_eq!(
            game_exe_text(&settings),
            (format!("{} (missing)", gone.display()), Tone::Bad)
        );
    }

    /// The larp.exe row: the chosen file, or "not found" (only checked where
    /// the standard build is not there to be found).
    #[test]
    fn the_larp_exe_row_shows_the_file_or_not_found() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let chosen = dir.path().join("larp.exe");
        std::fs::write(&chosen, b"MZ").expect("a fake larp");
        let mut settings = Settings {
            larp_exe: Some(chosen.clone()),
            ..Default::default()
        };
        assert_eq!(
            larp_exe_text(&settings),
            (chosen.display().to_string(), Tone::Muted)
        );
        settings.larp_exe = Some(dir.path().join("missing.exe"));
        assert_eq!(
            larp_exe_text(&settings),
            ("not found".to_string(), Tone::Bad)
        );
    }

    /// Each row has Browse…; Auto only where something explicit is set, and
    /// never for the folder.
    #[test]
    fn auto_buttons_exist_only_for_explicit_choices() {
        let none = rows(&Settings::default());
        let labels: Vec<_> = none.iter().map(|row| row.label).collect();
        assert_eq!(labels, ["Game folder", "Game exe", "larp.exe"]);
        let browse: Vec<_> = none.iter().map(|row| row.browse).collect();
        assert_eq!(
            browse,
            [
                PathAction::BrowseGameDir,
                PathAction::BrowseGameExe,
                PathAction::BrowseLarpExe
            ]
        );
        assert!(none.iter().all(|row| row.clear.is_none()));
        let set = rows(&Settings {
            game_dir: Some(PathBuf::from(r"D:\Games\Example")),
            game_exe: Some(PathBuf::from(r"D:\x\y.exe")),
            larp_exe: Some(PathBuf::from(r"D:\larp\larp.exe")),
            ..Default::default()
        });
        let clear: Vec<_> = set.iter().map(|row| row.clear).collect();
        assert_eq!(
            clear,
            [
                None,
                Some(PathAction::ClearGameExe),
                Some(PathAction::ClearLarpExe)
            ]
        );
    }

    /// The NVIDIA-only choices are offered only with an NVIDIA card; a saved
    /// one is always shown.
    #[test]
    fn nvidia_only_choices_are_offered_only_with_nvidia() {
        let without = |choice: LarpUpscaler| !choice.needs_nvidia();
        assert_eq!(
            offered(&LarpUpscaler::ALL, LarpUpscaler::GameDefault, without),
            [
                LarpUpscaler::GameDefault,
                LarpUpscaler::Fsr,
                LarpUpscaler::Off
            ]
        );
        assert_eq!(
            offered(&LarpUpscaler::ALL, LarpUpscaler::Dlss, without),
            LarpUpscaler::ALL,
            "a saved DLSS stays in the list"
        );
        assert_eq!(
            offered(&LarpUpscaler::ALL, LarpUpscaler::Fsr, |_| true),
            LarpUpscaler::ALL
        );
        let frames = |choice: LarpFrameGen| !choice.needs_nvidia();
        assert_eq!(
            offered(&LarpFrameGen::ALL, LarpFrameGen::GameDefault, frames),
            [
                LarpFrameGen::GameDefault,
                LarpFrameGen::Off,
                LarpFrameGen::X2
            ]
        );
        assert_eq!(
            offered(&LarpFrameGen::ALL, LarpFrameGen::X4, frames),
            [
                LarpFrameGen::GameDefault,
                LarpFrameGen::Off,
                LarpFrameGen::X2,
                LarpFrameGen::X4
            ],
            "a saved 4x stays, 3x does not"
        );
    }

    /// Both widgets draw, in both sizes and in every view, and change
    /// nothing by themselves (a headless egui pass: no clicks, no input).
    #[test]
    fn the_widgets_draw_in_both_sizes_and_change_nothing() {
        let ctx = egui::Context::default();
        let settings = Settings::default();
        let mut saved = LarpOptions {
            upscaler: LarpUpscaler::Dlss,
            frame_generation: LarpFrameGen::X3,
            reflex: LarpReflex::On,
            ..Default::default()
        };
        let before = saved;
        let ini =
            LarpIni::parse("[picture]\n; X. Y.\n; Values: default, 30, 40, 60.\nframe_rate = 40\n");
        for (compact, vendor, nvidia) in [
            (false, None, Some(false)),
            (true, Some(GpuVendor::Amd), Some(false)),
            (false, None, None),
            (true, Some(GpuVendor::Nvidia), Some(true)),
            (false, Some(GpuVendor::Other), Some(true)),
            (false, Some(GpuVendor::Amd), Some(true)),
        ] {
            let mut action = None;
            let mut changed = false;
            let file = IniView {
                ini: Some(&ini),
                larp_running: compact,
            };
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                action = path_rows(ui, &settings, compact);
                let edits = options(
                    ui,
                    &mut saved,
                    file,
                    vendor,
                    nvidia,
                    compact,
                    Part::Graphics,
                );
                changed = edits.launcher || !edits.ini.is_empty();
            });
            // Nothing renders here; egui wants its texture changes handled.
            output.textures_delta.clear();
            assert_eq!(action, None);
            assert!(!changed);
        }
        assert_eq!(saved, before);
    }

    /// Every text the options card draws in a headless pass with no
    /// settings.ini, one per line.
    fn drawn_text(
        options_in: LarpOptions,
        vendor: Option<GpuVendor>,
        nvidia: Option<bool>,
    ) -> String {
        drawn_text_with(options_in, IniView::default(), vendor, nvidia)
    }

    /// [`drawn_text`] with the settings file given.
    fn drawn_text_with(
        options_in: LarpOptions,
        file: IniView<'_>,
        vendor: Option<GpuVendor>,
        nvidia: Option<bool>,
    ) -> String {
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
        let mut saved = options_in;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            options(ui, &mut saved, file, vendor, nvidia, false, Part::Graphics);
            options(ui, &mut saved, file, vendor, nvidia, false, Part::Memory);
        });
        output.textures_delta.clear();
        let mut lines = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut lines);
        }
        lines.join("\n")
    }

    /// The vendor decides which choices apply.
    #[test]
    fn the_nvidia_choices_follow_the_cards_make() {
        use GpuVendor::{Amd, Nvidia, Other};
        assert!(nvidia_choices_apply(Some(Nvidia), Some(false)));
        assert!(
            !nvidia_choices_apply(Some(Amd), Some(true)),
            "AMD view: never"
        );
        assert!(nvidia_choices_apply(Some(Other), Some(true)));
        assert!(!nvidia_choices_apply(Some(Other), Some(false)));
        assert!(!nvidia_choices_apply(None, None), "still scanning");
        // The AMD view: Auto / FSR / Off, and frame generation to 2x.
        let amd_upscalers = offered(&LarpUpscaler::ALL, LarpUpscaler::GameDefault, |choice| {
            !choice.needs_nvidia() || nvidia_choices_apply(Some(Amd), Some(true))
        });
        assert_eq!(
            amd_upscalers
                .iter()
                .map(|c| c.label_on(Some(Amd)))
                .collect::<Vec<_>>(),
            ["Auto (FSR)", "FSR", "Off"]
        );
        let amd_frames = offered(&LarpFrameGen::ALL, LarpFrameGen::GameDefault, |choice| {
            !choice.needs_nvidia() || nvidia_choices_apply(Some(Amd), Some(true))
        });
        assert_eq!(
            amd_frames.iter().map(|c| c.label()).collect::<Vec<_>>(),
            ["Game default", "Off", "2x"]
        );
        // The NVIDIA view: all of them.
        let nv_upscalers = offered(&LarpUpscaler::ALL, LarpUpscaler::GameDefault, |choice| {
            !choice.needs_nvidia() || nvidia_choices_apply(Some(Nvidia), Some(true))
        });
        assert_eq!(
            nv_upscalers
                .iter()
                .map(|c| c.label_on(Some(Nvidia)))
                .collect::<Vec<_>>(),
            ["Auto (DLSS)", "FSR", "DLSS", "Off"]
        );
        assert_eq!(
            offered(&LarpFrameGen::ALL, LarpFrameGen::GameDefault, |choice| {
                !choice.needs_nvidia() || nvidia_choices_apply(Some(Nvidia), Some(true))
            }),
            LarpFrameGen::ALL
        );
    }

    /// The heading names the card the launch uses.
    #[test]
    fn the_graphics_heading_names_the_card() {
        let card = |name: &str, vendor_id: u32| AdapterInfo {
            name: name.into(),
            vendor_id,
            device_id: 1,
            dedicated_vram_bytes: 16 << 30,
            luid: 1,
            is_hardware: true,
            sm66: true,
            mesh_shaders: true,
            note: String::new(),
        };
        assert_eq!(graphics_heading(None), "Graphics");
        assert_eq!(
            graphics_heading(Some(&card("AMD Radeon RX 9070 XT", 0x1002))),
            "Graphics — AMD Radeon RX 9070 XT"
        );
        assert_eq!(
            graphics_heading(Some(&card("NVIDIA GeForce RTX 4080", 0x10DE))),
            "Graphics — NVIDIA GeForce RTX 4080"
        );
    }

    /// What each view draws, read from a headless render: the AMD view has
    /// no Reflex row and no NVIDIA note; the NVIDIA view has both; the
    /// generic view (other make, or still scanning) has neither. The Memory
    /// group is the same in all of them.
    #[test]
    fn each_view_draws_its_own_rows() {
        let defaults = LarpOptions::default();
        for (vendor, nvidia) in [
            (Some(GpuVendor::Amd), Some(false)),
            (Some(GpuVendor::Nvidia), Some(true)),
            (Some(GpuVendor::Other), Some(false)),
            (None, None),
        ] {
            let text = drawn_text(defaults, vendor, nvidia);
            for common in [
                "Display",
                "FPS cap",
                "Upscaler",
                "Frame generation",
                "Profile",
                "Textures",
                "Quiet logs",
            ] {
                assert!(text.contains(common), "{vendor:?}: {common}\n{text}");
            }
        }
        // AMD: Auto reads FSR, no Reflex, no NVIDIA note.
        let amd = drawn_text(defaults, Some(GpuVendor::Amd), Some(true));
        assert!(amd.contains("Auto (FSR)"), "{amd}");
        assert!(
            !amd.contains("Reflex") && !amd.contains("nv-profile"),
            "{amd}"
        );
        assert!(!amd.contains("needs an NVIDIA card"), "{amd}");
        // NVIDIA: Auto reads DLSS, a Reflex row, the nv-profile note.
        let nvidia = drawn_text(defaults, Some(GpuVendor::Nvidia), Some(true));
        assert!(nvidia.contains("Auto (DLSS)"), "{nvidia}");
        assert!(nvidia.contains("Reflex"), "{nvidia}");
        assert!(nvidia.contains(NVIDIA_PROFILE_NOTE), "{nvidia}");
        assert!(!nvidia.contains("needs an NVIDIA card"), "{nvidia}");
        // Generic (other make, or scanning): the current generic set.
        for (vendor, nvidia_seen) in [(Some(GpuVendor::Other), Some(false)), (None, None)] {
            let generic = drawn_text(defaults, vendor, nvidia_seen);
            assert!(
                generic.contains("Auto (DLSS on NVIDIA, else FSR)"),
                "{generic}"
            );
            assert!(!generic.contains("Reflex") && !generic.contains("nv-profile"));
        }
    }

    /// A saved choice that does not apply stays visible, selected, with the
    /// orange note: DLSS, 3x and Reflex on AMD. Nothing is noted while the
    /// scan runs, or on an NVIDIA card.
    #[test]
    fn saved_choices_that_do_not_apply_stay_with_a_note() {
        let saved = LarpOptions {
            upscaler: LarpUpscaler::Dlss,
            frame_generation: LarpFrameGen::X3,
            reflex: LarpReflex::Boost,
            ..Default::default()
        };
        let amd = drawn_text(saved, Some(GpuVendor::Amd), Some(true));
        for line in [
            "DLSS needs an NVIDIA card; the card in use is not one.",
            "3x needs an NVIDIA card; the card in use is not one.",
            "Reflex needs an NVIDIA card; the card in use is not one.",
        ] {
            assert!(amd.contains(line), "{line}\n{amd}");
        }
        assert!(amd.contains("DLSS") && amd.contains("3x") && amd.contains("Boost"));
        // No NVIDIA card at all: the older wording.
        let none = drawn_text(saved, Some(GpuVendor::Amd), Some(false));
        assert!(
            none.contains("DLSS needs an NVIDIA card; none was detected."),
            "{none}"
        );
        // Still scanning: Reflex still shows (it is saved) but nothing is
        // noted yet.
        let scanning = drawn_text(saved, None, None);
        assert!(
            scanning.contains("Reflex") && !scanning.contains("needs an NVIDIA"),
            "{scanning}"
        );
        // On NVIDIA nothing needs a note.
        let nvidia = drawn_text(saved, Some(GpuVendor::Nvidia), Some(true));
        assert!(!nvidia.contains("needs an NVIDIA"), "{nvidia}");
    }

    /// A settings.ini shaped like larp's, for the six options.
    fn ini_text(frame_rate: &str, upscaler: &str, mode: &str, textures: &str) -> String {
        format!(
            "[picture]\n\n\
             ; Frame-rate cap. Frames a second.\n; Values: default, 30, 40, 60. Takes effect at once. LARP_FRAME_RATE wins over it.\nframe_rate = {frame_rate}\n\n\
             ; Upscaler. What upscales.\n; Values: default, off, dlss, fsr. Takes effect at once.\nupscaler = {upscaler}\n\n\
             ; Upscaler mode. Render size.\n; Values: default, quality, balanced, performance, ultra performance. Takes effect at once.\nupscaler_mode = {mode}\n\n\
             ; Frame generation. Pictures between.\n; Values: default, off, 2x, 3x, 4x. Takes effect at once.\nframe_generation = default\n\n\
             ; NVIDIA Reflex. Late tick.\n; Values: default, off, on, boost. Takes effect at once.\nreflex = default\n\n\
             ; Texture detail. Coarser.\n; Values: default, full, 1 level down, 2 levels down. Takes effect at once.\ntexture_detail = {textures}\n"
        )
    }

    /// The rows read the file when it has the value, else the launcher's own
    /// field; changes become writes of exactly the keys that differ.
    #[test]
    fn the_rows_read_the_file_and_write_the_keys_that_changed() {
        let launcher = LarpOptions {
            fps_cap: LarpFpsCap::Fps30,
            upscaler: LarpUpscaler::Dlss,
            ..Default::default()
        };
        // No file: the launcher's own values.
        assert_eq!(effective(&launcher, None), launcher);
        // A file: its values win (the launcher's fields are a migration
        // source only), the launcher-owned ones are untouched.
        let ini = LarpIni::parse(&ini_text("60", "fsr", "balanced", "1 level down"));
        let view = effective(
            &LarpOptions {
                profile: LarpProfile::SeriesS,
                quiet_logs: true,
                ..launcher
            },
            Some(&ini),
        );
        assert_eq!(view.fps_cap, LarpFpsCap::Fps60);
        assert_eq!(view.upscaler, LarpUpscaler::Fsr);
        assert_eq!(view.upscaler_quality, LarpUpscalerQuality::Balanced);
        assert_eq!(view.frame_generation, LarpFrameGen::GameDefault);
        assert_eq!(view.reflex, LarpReflex::GameDefault);
        assert_eq!(view.textures, LarpTextures::Optimized);
        assert_eq!(view.profile, LarpProfile::SeriesS);
        assert!(view.quiet_logs);
        // A value larp does not list falls back to the launcher's field.
        let odd = LarpIni::parse(&ini_text("61", "fsr", "balanced", "3 levels down"));
        let view = effective(&launcher, Some(&odd));
        assert_eq!(view.fps_cap, LarpFpsCap::Fps30);
        assert_eq!(view.textures, LarpTextures::Quality);
        // The writes: one per changed option, the ini's own key and text.
        let before = effective(&LarpOptions::default(), Some(&ini));
        assert!(ini_edits(&before, &before).is_empty());
        let after = LarpOptions {
            fps_cap: LarpFpsCap::Fps40,
            upscaler: LarpUpscaler::Off,
            upscaler_quality: LarpUpscalerQuality::UltraPerformance,
            frame_generation: LarpFrameGen::X3,
            reflex: LarpReflex::Boost,
            textures: LarpTextures::Quality,
            ..before
        };
        assert_eq!(
            ini_edits(&before, &after),
            [
                ("frame_rate", "40".to_string()),
                ("upscaler", "off".to_string()),
                ("upscaler_mode", "ultra performance".to_string()),
                ("frame_generation", "3x".to_string()),
                ("reflex", "boost".to_string()),
                ("texture_detail", "default".to_string()),
            ]
        );
        // The launcher-owned options are not writes.
        let launcher_only = LarpOptions {
            display: LarpDisplay::Windowed,
            profile: LarpProfile::SeriesS,
            quiet_logs: true,
            ..before
        };
        assert!(ini_edits(&before, &launcher_only).is_empty());
        // Every write is a value its option lists in a real file.
        let mut real = LarpIni::parse(&ini_text("default", "default", "default", "default"));
        for (key, value) in ini_edits(&before, &after) {
            assert!(real.set(key, &value).is_ok(), "{key} = {value}");
        }
    }

    /// The editable state, and the notes: no file, larp running, free.
    #[test]
    fn the_rows_are_disabled_without_a_file_and_while_larp_runs() {
        let ini = LarpIni::parse(&ini_text("60", "fsr", "balanced", "default"));
        let free = IniView {
            ini: Some(&ini),
            larp_running: false,
        };
        assert!(free.editable());
        assert!(
            !IniView {
                ini: Some(&ini),
                larp_running: true
            }
            .editable()
        );
        assert!(!IniView::default().editable());
        let vendor = Some(GpuVendor::Amd);
        let defaults = LarpOptions::default();
        // Free: the file's values, the new settings note, no extra note.
        let text = drawn_text_with(defaults, free, vendor, Some(false));
        assert!(text.contains(OPTIONS_NOTE), "{text}");
        assert!(!text.contains("Game default leaves the setting"), "{text}");
        assert!(
            !text.contains(RUNNING_NOTE) && !text.contains(NO_FILE_NOTE),
            "{text}"
        );
        assert!(
            text.contains("60") && text.contains("FSR") && text.contains("Balanced"),
            "{text}"
        );
        // larp running: the same values and the F10 note.
        let running = IniView {
            ini: Some(&ini),
            larp_running: true,
        };
        let text = drawn_text_with(defaults, running, vendor, Some(false));
        assert!(text.contains(RUNNING_NOTE), "{text}");
        assert!(text.contains("Balanced"), "{text}");
        assert!(!text.contains(NO_FILE_NOTE), "{text}");
        // No file: the launcher's values and the launch-once note.
        let launcher = LarpOptions {
            fps_cap: LarpFpsCap::Fps30,
            ..Default::default()
        };
        let text = drawn_text_with(launcher, IniView::default(), vendor, Some(false));
        assert!(text.contains(NO_FILE_NOTE), "{text}");
        assert!(!text.contains(RUNNING_NOTE), "{text}");
        assert!(text.contains("30"), "{text}");
        // A saved DLSS in the file still draws the orange note on AMD.
        let dlss = LarpIni::parse(&ini_text("60", "dlss", "balanced", "default"));
        let text = drawn_text_with(
            defaults,
            IniView {
                ini: Some(&dlss),
                larp_running: false,
            },
            vendor,
            Some(true),
        );
        assert!(
            text.contains("DLSS needs an NVIDIA card; the card in use is not one."),
            "{text}"
        );
    }
}
