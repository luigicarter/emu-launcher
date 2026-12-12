//! The larp-only pieces both launchers draw: the three path rows (game
//! folder, game exe, larp.exe) and larp's start-up options. The windows
//! keep the dialogs and the persisting; these functions only draw, and say
//! what was clicked or changed.

use eframe::egui;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::larp_ini::{IniSession, LarpIni, POLL_EVERY, running_larp_images};
use super::{
    GpuVendor, LarpDisplay, LarpFpsCap, LarpFrameGen, LarpOptions, LarpProfile, LarpReflex,
    LarpTextures, LarpUpscaler, LarpUpscalerQuality, Settings, truncate_middle,
};
use crate::gpu::AdapterInfo;
use crate::larp_flags::{self as flags, FlagState};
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

/// How many characters of a path fit in `width` points in the monospace face.
fn chars_for(width: f32) -> usize {
    ((width / 7.4).floor() as usize).max(14)
}

/// Draws the three path rows — "Game folder", "Game exe", "larp.exe" — each
/// with the path (cut in the middle to fit, whole on hover) and a Browse…
/// button (and an Auto button where something explicit is set), right
/// aligned. `compact` is for the narrow window: the buttons are the same, the
/// paths cut shorter. Returns what was clicked, if anything.
pub fn path_rows(ui: &mut egui::Ui, settings: &Settings, compact: bool) -> Option<PathAction> {
    draw_rows(ui, settings, compact, 3)
}

/// [`path_rows`] without the larp.exe row: the game folder and the game exe,
/// which every translation layer shares (the VODKA page draws these).
pub fn game_path_rows(ui: &mut egui::Ui, settings: &Settings, compact: bool) -> Option<PathAction> {
    draw_rows(ui, settings, compact, 2)
}

/// The first `count` of the path rows.
fn draw_rows(
    ui: &mut egui::Ui,
    settings: &Settings,
    compact: bool,
    count: usize,
) -> Option<PathAction> {
    let mut action = None;
    for row in rows(settings).into_iter().take(count) {
        style::row(ui, row.label, |ui| {
            let width = ui.available_width();
            ui.allocate_ui_with_layout(
                egui::vec2(width, style::ROW_HEIGHT),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    if style::small_button(ui, "Browse…").clicked() {
                        action = Some(row.browse);
                    }
                    if let Some(clear) = row.clear
                        && style::small_button(ui, "Auto").clicked()
                    {
                        action = Some(clear);
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let room = ui.available_width();
                        let max = chars_for(room).min(if compact { 26 } else { 80 });
                        let color = match row.tone {
                            Tone::Normal => style::TEXT,
                            other => other.palette(),
                        };
                        style::path_text(ui, &truncate_middle(&row.text, max), &row.text, color);
                    });
                },
            );
        });
    }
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

/// One option as a segmented control, or — `as_combo` — a drop-down.
/// Returns whether the choice changed.
fn choice<'a, T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id: &str,
    as_combo: bool,
    current: &mut T,
    shown: &[T],
    label: impl Fn(T) -> &'a str,
) -> bool {
    let mut changed = false;
    if as_combo {
        egui::ComboBox::from_id_salt(id)
            .selected_text(label(*current))
            .width(210.0)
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
        let options: Vec<(T, &str)> = shown
            .iter()
            .map(|&candidate| (candidate, label(candidate)))
            .collect();
        changed = style::segmented(ui, id, current, &options);
    }
    changed
}

/// Whether the NVIDIA-only choices (DLSS, 3x/4x frame generation, Reflex)
/// apply: on an NVIDIA card always, on an AMD card never, otherwise (Intel or
/// another make, or the card not known yet) when a detected hardware adapter
/// is NVIDIA's (`nvidia`: `None` while the GPUs are still being detected).
pub fn nvidia_choices_apply(vendor: Option<GpuVendor>, nvidia: Option<bool>) -> bool {
    match vendor {
        Some(GpuVendor::Nvidia) => true,
        Some(GpuVendor::Amd) => false,
        Some(GpuVendor::Intel | GpuVendor::Other) | None => nvidia == Some(true),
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
    style::note(
        ui,
        format!("{label} needs an NVIDIA card; {why}."),
        Tone::Warn,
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

/// A choice of the FPS cap row: larp's own caps (written to settings.ini) and
/// the two the launcher adds, which settings.ini cannot hold and the launch
/// passes as `LARP_FRAME_RATE` ([`Settings::larp_frame_rate_high`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FpsChoice {
    Cap(LarpFpsCap),
    Fps120,
    Fps240,
}

impl FpsChoice {
    /// The choices in the row, in order.
    pub const ALL: [FpsChoice; 6] = [
        FpsChoice::Cap(LarpFpsCap::GameDefault),
        FpsChoice::Cap(LarpFpsCap::Fps30),
        FpsChoice::Cap(LarpFpsCap::Fps40),
        FpsChoice::Cap(LarpFpsCap::Fps60),
        FpsChoice::Fps120,
        FpsChoice::Fps240,
    ];

    /// What the row shows: the launcher's 120 or 240 whenever one is set,
    /// whatever settings.ini holds, else the file's cap.
    pub fn of(cap: LarpFpsCap, high: Option<u32>) -> FpsChoice {
        match high {
            Some(120) => FpsChoice::Fps120,
            Some(240) => FpsChoice::Fps240,
            _ => FpsChoice::Cap(cap),
        }
    }

    /// The 120 or 240 this choice stores in the launcher's settings (`None`
    /// for a cap of larp's own, which clears it).
    pub fn high(self) -> Option<u32> {
        match self {
            FpsChoice::Cap(_) => None,
            FpsChoice::Fps120 => Some(120),
            FpsChoice::Fps240 => Some(240),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            FpsChoice::Cap(cap) => cap.label(),
            FpsChoice::Fps120 => "120",
            FpsChoice::Fps240 => "240",
        }
    }
}

/// What the Display row says under it.
pub const DISPLAY_HINT: &str = "larp has no exclusive fullscreen: Borderless covers the whole screen. It applies when the game starts.";

/// What the FPS cap row says while 120 or 240 is chosen.
pub const FPS_HIGH_HINT: &str =
    "120 and 240 are set when the game starts and win over the in-game cap (F10).";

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
    /// The DLSS preset row was clicked: the new state of the user's
    /// `LARP_DLSS_PRESET` flag (see [`DLSS_PRESET_FLAG`]).
    pub dlss_preset: Option<FlagState>,
    /// The FPS cap row was changed: the new value of
    /// [`Settings::larp_frame_rate_high`] (`Some(Some(120))` for 120,
    /// `Some(None)` for one of larp's own caps). Nothing of 120 or 240 is ever
    /// in [`Edits::ini`].
    pub frame_rate_high: Option<Option<u32>>,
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
///
/// The DLSS preset row after Reflex is a view over the user's own
/// `LARP_DLSS_PRESET` flag (not a setting of its own): `preset` is the flag's
/// state now, and a click is returned in [`Edits::dlss_preset`] for the caller
/// to store (see [`graphics_options`]).
///
/// The FPS cap row is a view over `frame_rate_high` (the launcher's 120 or 240,
/// [`Settings::frame_rate_high`]) and settings.ini's `frame_rate`: with a high
/// cap set the row shows it; a pick of 120 or 240 is returned in
/// [`Edits::frame_rate_high`] and writes nothing to the file; a pick of one
/// of larp's own caps clears it and is written to the file as before.
const PORT_DISPLAY_HINT: &str =
    "No exclusive fullscreen: Borderless covers the whole screen. It applies when the game starts.";

struct OptionsChrome<'a> {
    id_prefix: &'a str,
    show_dlss_preset: bool,
    display_hint: &'a str,
    options_note: &'a str,
    no_file_note: &'a str,
    running_note: &'a str,
    show_nvidia_profile_hint: bool,
}

impl OptionsChrome<'_> {
    const LARP: Self = OptionsChrome {
        id_prefix: "larp",
        show_dlss_preset: true,
        display_hint: DISPLAY_HINT,
        options_note: OPTIONS_NOTE,
        no_file_note: NO_FILE_NOTE,
        running_note: RUNNING_NOTE,
        show_nvidia_profile_hint: true,
    };
}

#[allow(clippy::too_many_arguments)]
pub fn options(
    ui: &mut egui::Ui,
    options: &mut LarpOptions,
    file: IniView<'_>,
    vendor: Option<GpuVendor>,
    nvidia: Option<bool>,
    compact: bool,
    part: Part,
    preset: &FlagState,
    frame_rate_high: Option<u32>,
) -> Edits {
    options_with_chrome(
        ui,
        options,
        file,
        vendor,
        nvidia,
        compact,
        part,
        preset,
        frame_rate_high,
        &OptionsChrome::LARP,
    )
}

#[allow(clippy::too_many_arguments)]
fn options_with_chrome(
    ui: &mut egui::Ui,
    options: &mut LarpOptions,
    file: IniView<'_>,
    vendor: Option<GpuVendor>,
    nvidia: Option<bool>,
    compact: bool,
    part: Part,
    preset: &FlagState,
    frame_rate_high: Option<u32>,
    chrome: &OptionsChrome<'_>,
) -> Edits {
    let mut changed = false;
    let mut dlss_edit = None;
    let mut high_edit = None;
    let before = effective(options, file.ini);
    let mut view = before;
    let editable = file.editable();
    let nvidia_ok = nvidia_choices_apply(vendor, nvidia);
    // The orange notes wait until the scan is done.
    let note = nvidia.is_some() && !nvidia_ok;
    let id = |suffix: &str| format!("{}-{suffix}", chrome.id_prefix);
    {
        let ui = &mut *ui;
        if part == Part::Graphics {
            style::row(ui, "Display", |ui| {
                ui.vertical(|ui| {
                    // An old settings.toml's "Fullscreen" shows as Borderless.
                    let mut shown = options.display.normalized();
                    if choice(
                        ui,
                        &id("display"),
                        compact,
                        &mut shown,
                        &LarpDisplay::ALL,
                        LarpDisplay::label,
                    ) {
                        options.display = shown;
                        changed = true;
                    }
                    hint(ui, chrome.display_hint);
                });
            });
            style::divider(ui);

            style::row(ui, "FPS cap", |ui| {
                ui.vertical(|ui| {
                    let shown = FpsChoice::of(view.fps_cap, frame_rate_high);
                    let mut picked = shown;
                    ui.add_enabled_ui(editable, |ui| {
                        choice(
                            ui,
                            &id("fps"),
                            compact,
                            &mut picked,
                            &FpsChoice::ALL,
                            FpsChoice::label,
                        )
                    });
                    if picked != shown {
                        high_edit = Some(picked.high());
                        // One of larp's own caps goes to settings.ini (when it
                        // differs from what the file holds); 120 and 240 do
                        // not touch the file.
                        if let FpsChoice::Cap(cap) = picked {
                            view.fps_cap = cap;
                        }
                    }
                    if picked.high().is_some() {
                        hint(ui, FPS_HIGH_HINT);
                    }
                });
            });
            style::divider(ui);

            style::row(ui, "Upscaler", |ui| {
                ui.vertical(|ui| {
                    let shown = offered(&LarpUpscaler::ALL, view.upscaler, |choice| {
                        !choice.needs_nvidia() || nvidia_ok
                    });
                    // Long labels: always a drop-down.
                    ui.add_enabled_ui(editable, |ui| {
                        choice(
                            ui,
                            &id("upscaler"),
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
            });

            if view.upscaler != LarpUpscaler::Off {
                style::divider(ui);
                style::row(ui, "Upscaler quality", |ui| {
                    ui.add_enabled_ui(editable, |ui| {
                        choice(
                            ui,
                            &id("quality"),
                            true,
                            &mut view.upscaler_quality,
                            &LarpUpscalerQuality::ALL,
                            LarpUpscalerQuality::label,
                        )
                    });
                });
            }
            style::divider(ui);

            style::row(ui, "Frame generation", |ui| {
                ui.vertical(|ui| {
                    let shown = offered(&LarpFrameGen::ALL, view.frame_generation, |choice| {
                        !choice.needs_nvidia() || nvidia_ok
                    });
                    ui.add_enabled_ui(editable, |ui| {
                        choice(
                            ui,
                            &id("framegen"),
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
            });

            // Reflex is NVIDIA's: its row shows on an NVIDIA card, and on
            // any other while a choice is saved (with the note).
            if vendor == Some(GpuVendor::Nvidia) || view.reflex != LarpReflex::GameDefault {
                style::divider(ui);
                style::row(ui, "Reflex", |ui| {
                    ui.vertical(|ui| {
                        ui.add_enabled_ui(editable, |ui| {
                            choice(
                                ui,
                                &id("reflex"),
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
                });
            }

            if chrome.show_dlss_preset {
                // The DLSS preset (env-only in larp): on an NVIDIA card while
                // DLSS can run, and on any other while a choice is stored (with
                // the note). It is the user's flag, so it is not tied to larp's
                // settings file.
                let stored = DlssPreset::of(preset);
                let dlss_runs = vendor == Some(GpuVendor::Nvidia)
                    && !matches!(view.upscaler, LarpUpscaler::Off | LarpUpscaler::Fsr);
                if dlss_runs || stored != DlssPreset::Default {
                    style::divider(ui);
                    style::row(ui, "DLSS preset", |ui| {
                        ui.vertical(|ui| {
                            let extra = DlssPreset::extra_label(preset);
                            let mut shown = DlssPreset::PICKS.to_vec();
                            if stored == DlssPreset::Extra {
                                shown.push(DlssPreset::Extra);
                            }
                            let mut picked = stored;
                            choice(
                                ui,
                                &id("dlss-preset"),
                                compact,
                                &mut picked,
                                &shown,
                                |pick| pick.label(&extra),
                            );
                            if picked != stored {
                                dlss_edit = Some(picked.state());
                            }
                            if note && stored != DlssPreset::Default {
                                nvidia_note(ui, "DLSS preset", nvidia);
                            }
                            hint(ui, DLSS_PRESET_HINT);
                        });
                    });
                }
            }
        }
        // The Memory group: larp's profile, the textures preset, then
        // the quiet-logs switch.
        if part == Part::Memory {
            style::row(ui, "Profile", |ui| {
                changed |= choice(
                    ui,
                    &id("profile"),
                    true,
                    &mut options.profile,
                    &LarpProfile::ALL,
                    LarpProfile::label,
                );
            });
            style::divider(ui);

            style::row(ui, "Textures", |ui| {
                ui.vertical(|ui| {
                    ui.add_enabled_ui(editable, |ui| {
                        choice(
                            ui,
                            &id("textures"),
                            true,
                            &mut view.textures,
                            &LarpTextures::ALL,
                            LarpTextures::label,
                        )
                    });
                    hint(ui, TEXTURES_HINT);
                });
            });
            style::divider(ui);

            style::row(ui, "", |ui| {
                ui.vertical(|ui| {
                    changed |= ui.checkbox(&mut options.quiet_logs, "Quiet logs").changed();
                    hint(ui, QUIET_LOGS_HINT);
                });
            });
        }
    }
    if part == Part::Graphics {
        hint(ui, chrome.options_note);
        if file.ini.is_none() {
            hint(ui, chrome.no_file_note);
        } else if file.larp_running {
            hint(ui, chrome.running_note);
        }
        if chrome.show_nvidia_profile_hint && vendor == Some(GpuVendor::Nvidia) {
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
        dlss_preset: dlss_edit,
        frame_rate_high: high_edit,
    }
}

/// larp's switch for the DLSS model preset: read from the environment only
/// (it is not an option of settings.ini), so the launcher's flag store holds
/// it and the launch passes it like any flag the user set.
pub const DLSS_PRESET_FLAG: &str = "LARP_DLSS_PRESET";

/// What the DLSS preset row says under it.
pub const DLSS_PRESET_HINT: &str = "The DLSS model larp asks NVIDIA for (LARP_DLSS_PRESET). K, L and M are the transformer models. larp reads it when it starts.";

/// A choice of the DLSS preset row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DlssPreset {
    /// Not set: larp uses preset M.
    Default,
    J,
    K,
    L,
    M,
    /// What the flag holds when it is none of the above (a letter or number
    /// typed on the Flags page, or "Off (not passed)"): shown as the current
    /// choice, so nothing changes until another one is picked.
    Extra,
}

impl DlssPreset {
    /// The choices that are always offered.
    const PICKS: [DlssPreset; 5] = [
        DlssPreset::Default,
        DlssPreset::J,
        DlssPreset::K,
        DlssPreset::L,
        DlssPreset::M,
    ];

    /// The choice a flag state is. A value is read the way larp reads it
    /// (trimmed, the letter in either case); blank is the default.
    fn of(state: &FlagState) -> DlssPreset {
        match state {
            FlagState::Default => DlssPreset::Default,
            FlagState::Off => DlssPreset::Extra,
            FlagState::Value(value) => {
                let value = value.trim();
                if value.is_empty() {
                    return DlssPreset::Default;
                }
                DlssPreset::PICKS
                    .into_iter()
                    .find(|pick| pick.letter().is_some_and(|l| l.eq_ignore_ascii_case(value)))
                    .unwrap_or(DlssPreset::Extra)
            }
        }
    }

    /// The letter this choice stores; none for the default and the extra one.
    fn letter(self) -> Option<&'static str> {
        match self {
            DlssPreset::J => Some("J"),
            DlssPreset::K => Some("K"),
            DlssPreset::L => Some("L"),
            DlssPreset::M => Some("M"),
            DlssPreset::Default | DlssPreset::Extra => None,
        }
    }

    /// The flag state this choice stores: the default clears the flag.
    fn state(self) -> FlagState {
        match self.letter() {
            Some(letter) => FlagState::Value(letter.to_string()),
            None => FlagState::Default,
        }
    }

    /// What the extra choice reads for a flag state: "Custom: E" for a value,
    /// the page's own words for "Off".
    fn extra_label(state: &FlagState) -> String {
        match state {
            FlagState::Value(value) => format!("Custom: {}", value.trim()),
            FlagState::Off => "Off (not passed)".to_string(),
            FlagState::Default => String::new(),
        }
    }

    fn label(self, extra: &str) -> &str {
        match self {
            DlssPreset::Default => "Default (M)",
            DlssPreset::Extra => extra,
            pick => pick.letter().unwrap_or_default(),
        }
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
    let preset = flags::state_of(settings, DLSS_PRESET_FLAG);
    let high = settings.frame_rate_high();
    let edits = options(
        ui,
        &mut settings.larp,
        file,
        vendor,
        nvidia,
        false,
        part,
        &preset,
        high,
    );
    save |= edits.launcher;
    if let Some(high) = edits.frame_rate_high
        && settings.larp_frame_rate_high != high
    {
        settings.larp_frame_rate_high = high;
        save = true;
    }
    if let Some(state) = edits.dlss_preset {
        save |= flags::set_state(settings, DLSS_PRESET_FLAG, state);
    }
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
        style::note(ui, format!("settings.ini: {error}"), Tone::Bad);
    }
    save
}

/// The muted small print under a Memory option; it wraps.
fn hint(ui: &mut egui::Ui, text: &str) {
    style::note(ui, text, Tone::Muted);
}

/// What the Textures row says.
pub const TEXTURES_HINT: &str =
    "Optimized: less VRAM, slightly softer textures, for when the card's memory fills.";
/// What the Quiet logs row says.
pub const QUIET_LOGS_HINT: &str = "Only warnings and errors in the launch log.";

/// Sub-tabs shown at the top of every emulator pane (`Launch | Setup | Settings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PortSubTab {
    #[default]
    Launch,
    Setup,
    Settings,
}

impl PortSubTab {
    pub fn tabs(update_available: bool) -> [(PortSubTab, &'static str); 3] {
        [
            (PortSubTab::Launch, "Launch"),
            (
                PortSubTab::Setup,
                if update_available {
                    "Setup (update)"
                } else {
                    "Setup"
                },
            ),
            (PortSubTab::Settings, "Settings"),
        ]
    }
}

/// Graphics card heading (`"Graphics — <active GPU>"`, or `"Graphics"` while
/// scanning / no adapter is chosen).
pub fn graphics_card_title(
    settings: &Settings,
    adapters: &[crate::settings::AdapterInfo],
) -> String {
    let adapter = if let Some(demo_v) = crate::emulators::demo_vendor() {
        Some(match demo_v {
            GpuVendor::Nvidia => "NVIDIA GeForce RTX",
            GpuVendor::Amd => "AMD Radeon",
            GpuVendor::Intel => "Intel Arc",
            GpuVendor::Other => "GPU",
        }
        .to_string())
    } else {
        crate::settings::active_adapter(settings, adapters).map(|card| card.name.clone())
    };
    match adapter {
        Some(name) => format!("Graphics \u{2014} {name}"),
        None => "Graphics".to_string(),
    }
}

/// Draws the GPU-aware Graphics or Memory card options for VODKA and every
/// community port, synced live with that port's own `settings.ini` inside
/// `data_dir` plus per-port `port_frame_rate_high[port_id]`.
#[allow(clippy::too_many_arguments)]
pub fn port_graphics_options(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    session: &mut IniSession,
    port_id: &str,
    port_name: &str,
    data_dir: &Path,
    port_running: bool,
    vendor: Option<GpuVendor>,
    nvidia: Option<bool>,
    part: Part,
) -> bool {
    let game_exe = settings.resolved_game_exe();
    session.tick_port(
        std::time::Instant::now(),
        game_exe.as_deref(),
        data_dir,
        port_running,
    );
    ui.ctx().request_repaint_after(POLL_EVERY);

    let file = IniView {
        ini: session.ini(),
        larp_running: session.busy(),
    };
    let options_note = format!(
        "These are {port_name}'s own in-game settings. Changing them writes settings.ini right away."
    );
    let no_file_note = format!(
        "Launch once so {port_name} creates settings.ini — Display, Profile, 120/240 cap and Quiet logs already apply on first launch."
    );
    let running_note = format!("Close {port_name} to change its settings.");
    let chrome = OptionsChrome {
        id_prefix: port_id,
        show_dlss_preset: false,
        display_hint: PORT_DISPLAY_HINT,
        options_note: &options_note,
        no_file_note: &no_file_note,
        running_note: &running_note,
        show_nvidia_profile_hint: false,
    };
    let high = settings.port_frame_rate_high(port_id);
    let edits = options_with_chrome(
        ui,
        &mut settings.larp,
        file,
        vendor,
        nvidia,
        false,
        part,
        &FlagState::Default,
        high,
        &chrome,
    );

    let mut save = edits.launcher;
    if let Some(cap) = edits.frame_rate_high
        && settings.port_frame_rate_high(port_id) != cap
    {
        settings.set_port_frame_rate_high(port_id, cap);
        save = true;
    }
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
        style::note(ui, format!("settings.ini: {error}"), Tone::Bad);
    }
    save
}

/// Discovers and imports newer standalone-port saves into the launcher's
/// canonical shared save folder (`AppData\Local\larp\data`).
#[derive(Default)]
pub struct StandaloneImportState {
    checked: Option<Instant>,
    pub found: Vec<crate::saves::StandaloneSaves>,
    pub status: Option<(Tone, String)>,
}

impl StandaloneImportState {
    /// Refreshes standalone candidates against `shared_saves` from explicit
    /// roots (used directly by unit tests).
    pub fn refresh_from(&mut self, candidates: &[(&str, PathBuf)], shared_saves: &Path) {
        self.checked = Some(Instant::now());
        self.found = crate::saves::discover_newer_standalone(candidates, shared_saves);
    }

    fn poll(&mut self, shared_saves: &Path) {
        if cfg!(test) {
            return;
        }
        let stale = self
            .checked
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(10));
        if !stale {
            return;
        }
        let local = std::env::var_os("LOCALAPPDATA");
        let roaming = std::env::var_os("APPDATA");
        let candidates =
            crate::saves::known_standalone_roots(local.as_deref(), roaming.as_deref());
        self.refresh_from(&candidates, shared_saves);
    }
}

/// Draws a standalone-save import banner when newer saves are found in a
/// standalone port's folder (e.g. standalone Darner, jaxe, ReVIctory,
/// GimzzyLarp, vodka-rdna), letting the user back up and import them.
pub fn standalone_import_banner(
    ui: &mut egui::Ui,
    state: &mut StandaloneImportState,
    settings: &mut Settings,
    shared_saves: Option<&Path>,
    backups: &Path,
    any_runner_running: bool,
) -> bool {
    let mut save = false;
    if let Some(shared) = shared_saves {
        state.poll(shared);
        if let Some(newest) = state.found.first().cloned() {
            let prompt = format!(
                "Newer standalone saves found in {} ({})",
                newest.source_name,
                truncate_middle(&newest.data_dir.display().to_string(), 44)
            );
            let clicked = ui
                .add_enabled_ui(!any_runner_running, |ui| {
                    style::banner(ui, Tone::Accent, &prompt, Some("Import newest save"))
                })
                .inner;
            if any_runner_running {
                hint(ui, "Close the running game before importing standalone saves.");
            }
            if clicked {
                match crate::saves::import_standalone(
                    &newest,
                    shared,
                    backups,
                    &crate::saves::local_stamp(),
                    any_runner_running,
                ) {
                    Ok(_) => {
                        settings.last_backup = Some(crate::larp_update::unix_now());
                        save = true;
                        state.checked = None;
                        state.found.clear();
                        state.status = Some((
                            Tone::Good,
                            format!(
                                "Imported saves from {} (previous shared saves backed up).",
                                newest.source_name
                            ),
                        ));
                    }
                    Err(why) => {
                        state.status = Some((Tone::Bad, format!("Save import failed: {why}")));
                    }
                }
            }
        }
    }
    if let Some((tone, message)) = &state.status {
        style::note(ui, message.clone(), *tone);
    }
    save
}

/// Whether an NVIDIA card is available for DLSS / Reflex controls: `None`
/// while adapters are still scanning, honoring debug demo vendor overrides.
pub fn effective_nvidia(adapters: &[crate::settings::AdapterInfo], scanned: bool) -> Option<bool> {
    scanned.then(|| match crate::emulators::demo_vendor() {
        Some(GpuVendor::Nvidia) => true,
        Some(_) => false,
        None => crate::settings::has_nvidia_adapter(adapters),
    })
}

/// Draws the Shared saves & backups controls plus standalone-save import banner
/// for VODKA and community ports.
#[allow(clippy::too_many_arguments)]
pub fn port_saves_controls(
    ui: &mut egui::Ui,
    state: &mut StandaloneImportState,
    settings: &mut Settings,
    port_data_dir: &Path,
    shared_saves: Option<&Path>,
    backups: &Path,
    any_runner_running: bool,
) -> bool {
    let mut save = false;
    let shared_text = shared_saves
        .map(|dir| truncate_middle(&dir.display().to_string(), 44))
        .unwrap_or_else(|| "(no LOCALAPPDATA)".to_string());
    style::row(ui, "Live saves", |ui| {
        let width = ui.available_width();
        ui.allocate_ui_with_layout(
            egui::vec2(width, style::ROW_HEIGHT),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                if let Some(dir) = shared_saves {
                    if style::small_button(ui, "Back up now").clicked() {
                        state.status = Some(
                            match crate::saves::backup_saves(
                                dir,
                                backups,
                                "manual",
                                &crate::saves::local_stamp(),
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
                    if style::small_button(ui, "Open backups").clicked() {
                        let _ = std::fs::create_dir_all(backups);
                        let _ = std::process::Command::new("explorer").arg(backups).spawn();
                    }
                    if style::small_button(ui, "Open").clicked() {
                        let _ = std::fs::create_dir_all(dir);
                        let _ = std::process::Command::new("explorer").arg(dir).spawn();
                    }
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let label = ui.add(egui::Label::new(style::mono(shared_text, style::TEXT)).truncate());
                    if let Some(dir) = shared_saves {
                        label.on_hover_text(dir.display().to_string());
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
    hint(
        ui,
        &format!(
            "Saves link directly to AppData\\Local\\larp\\data; isolated settings.ini stays in {} · {last}",
            truncate_middle(&port_data_dir.display().to_string(), 42)
        ),
    );
    save |= standalone_import_banner(ui, state, settings, shared_saves, backups, any_runner_running);
    save
}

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
        // The DLSS preset row too: not set, a letter, one the row has no
        // button for, and "Off (not passed)".
        for (compact, vendor, nvidia, preset) in [
            (false, None, Some(false), FlagState::Default),
            (true, Some(GpuVendor::Amd), Some(false), FlagState::Default),
            (false, None, None, FlagState::Value("E".into())),
            (
                true,
                Some(GpuVendor::Nvidia),
                Some(true),
                FlagState::Value("K".into()),
            ),
            (
                false,
                Some(GpuVendor::Nvidia),
                Some(true),
                FlagState::Value("E".into()),
            ),
            (true, Some(GpuVendor::Nvidia), Some(true), FlagState::Off),
            (
                false,
                Some(GpuVendor::Other),
                Some(true),
                FlagState::Default,
            ),
            (
                false,
                Some(GpuVendor::Amd),
                Some(true),
                FlagState::Value("12".into()),
            ),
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
                    &preset,
                    None,
                );
                changed = edits.launcher || !edits.ini.is_empty() || edits.dlss_preset.is_some();
            });
            // Nothing renders here; egui wants its texture changes handled.
            output.textures_delta.clear();
            assert_eq!(action, None);
            assert!(!changed, "{preset:?}");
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
        drawn_text_flag(options_in, file, vendor, nvidia, &FlagState::Default)
    }

    /// [`drawn_text_with`] with the state of the user's `LARP_DLSS_PRESET`
    /// flag given.
    fn drawn_text_flag(
        options_in: LarpOptions,
        file: IniView<'_>,
        vendor: Option<GpuVendor>,
        nvidia: Option<bool>,
        preset: &FlagState,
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
            options(
                ui,
                &mut saved,
                file,
                vendor,
                nvidia,
                false,
                Part::Graphics,
                preset,
                None,
            );
            options(
                ui,
                &mut saved,
                file,
                vendor,
                nvidia,
                false,
                Part::Memory,
                preset,
                None,
            );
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
        // Intel is grouped with the other makes.
        assert!(nvidia_choices_apply(Some(GpuVendor::Intel), Some(true)));
        assert!(!nvidia_choices_apply(Some(GpuVendor::Intel), Some(false)));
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
        for (vendor, nvidia_seen) in [
            (Some(GpuVendor::Other), Some(false)),
            (Some(GpuVendor::Intel), Some(false)),
            (None, None),
        ] {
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

    /// The lines of a drawn card, trimmed.
    fn has_line(text: &str, wanted: &str) -> bool {
        text.lines().any(|line| line.trim() == wanted)
    }

    /// The DLSS preset row shows on an NVIDIA card while DLSS can run (Auto
    /// or DLSS), with the five choices and the hint; not on AMD with nothing
    /// stored, not on NVIDIA with FSR or the upscaler off.
    #[test]
    fn the_dlss_preset_row_shows_on_nvidia_while_dlss_can_run() {
        let nvidia = Some(GpuVendor::Nvidia);
        for upscaler in [LarpUpscaler::GameDefault, LarpUpscaler::Dlss] {
            let options_in = LarpOptions {
                upscaler,
                ..Default::default()
            };
            let text = drawn_text(options_in, nvidia, Some(true));
            assert!(has_line(&text, "DLSS preset"), "{upscaler:?}\n{text}");
            for choice in ["Default (M)", "J", "K", "L", "M"] {
                assert!(has_line(&text, choice), "{choice}\n{text}");
            }
            assert!(text.contains(DLSS_PRESET_HINT), "{text}");
            assert!(!text.contains("Custom"), "{text}");
            assert!(!text.contains("needs an NVIDIA card"), "{text}");
            // After the Reflex row, before the card's notes.
            let at = |needle: &str| text.find(needle).expect(needle);
            assert!(at("Reflex") < at("DLSS preset"), "{text}");
            assert!(at("DLSS preset") < at(OPTIONS_NOTE), "{text}");
        }
        for upscaler in [LarpUpscaler::Fsr, LarpUpscaler::Off] {
            let options_in = LarpOptions {
                upscaler,
                ..Default::default()
            };
            let text = drawn_text(options_in, nvidia, Some(true));
            assert!(!text.contains("DLSS preset"), "{upscaler:?}\n{text}");
            assert!(!text.contains(DLSS_PRESET_HINT), "{text}");
        }
        // The file's upscaler decides when there is one: FSR hides it, DLSS
        // shows it, whatever the launcher's own field says.
        let in_file = |upscaler: &str| {
            let ini = LarpIni::parse(&ini_text("60", upscaler, "balanced", "default"));
            drawn_text_with(
                LarpOptions::default(),
                IniView {
                    ini: Some(&ini),
                    larp_running: false,
                },
                nvidia,
                Some(true),
            )
        };
        assert!(!in_file("fsr").contains("DLSS preset"));
        assert!(in_file("dlss").contains("DLSS preset"));
        // AMD, another make and a card still being found: nothing stored,
        // no row.
        for (vendor, seen) in [
            (Some(GpuVendor::Amd), Some(true)),
            (Some(GpuVendor::Other), Some(true)),
            (None, None),
        ] {
            let text = drawn_text(LarpOptions::default(), vendor, seen);
            assert!(!text.contains("DLSS preset"), "{vendor:?}\n{text}");
        }
    }

    /// A value the row has no button for (set on the Flags page) is shown as
    /// the current choice, "Custom: <value>", on any card; and "Off (not
    /// passed)" reads the way the Flags page says it.
    #[test]
    fn a_stored_dlss_preset_the_row_does_not_offer_is_shown_as_custom() {
        let text_for = |vendor, seen, upscaler, preset: &FlagState| {
            drawn_text_flag(
                LarpOptions {
                    upscaler,
                    ..Default::default()
                },
                IniView::default(),
                vendor,
                seen,
                preset,
            )
        };
        let nvidia = Some(GpuVendor::Nvidia);
        let e = FlagState::Value("E".into());
        let text = text_for(nvidia, Some(true), LarpUpscaler::GameDefault, &e);
        assert!(has_line(&text, "Custom: E"), "{text}");
        assert!(
            has_line(&text, "Default (M)") && has_line(&text, "M"),
            "{text}"
        );
        // A number, and a value with blanks around it.
        let twelve = FlagState::Value(" 12 ".into());
        let text = text_for(nvidia, Some(true), LarpUpscaler::GameDefault, &twelve);
        assert!(has_line(&text, "Custom: 12"), "{text}");
        // Stored, it shows with FSR or the upscaler off too, so it is never
        // hidden, and on an AMD card with the note.
        for upscaler in [LarpUpscaler::Fsr, LarpUpscaler::Off] {
            let text = text_for(nvidia, Some(true), upscaler, &e);
            assert!(has_line(&text, "Custom: E"), "{upscaler:?}\n{text}");
            assert!(!text.contains("needs an NVIDIA card"), "{text}");
        }
        let amd = text_for(
            Some(GpuVendor::Amd),
            Some(true),
            LarpUpscaler::GameDefault,
            &e,
        );
        assert!(has_line(&amd, "Custom: E"), "{amd}");
        assert!(
            amd.contains("DLSS preset needs an NVIDIA card; the card in use is not one."),
            "{amd}"
        );
        let none = text_for(
            Some(GpuVendor::Amd),
            Some(false),
            LarpUpscaler::GameDefault,
            &FlagState::Value("K".into()),
        );
        assert!(
            none.contains("DLSS preset needs an NVIDIA card; none was detected."),
            "{none}"
        );
        // Still scanning: shown, nothing noted yet.
        let scanning = text_for(None, None, LarpUpscaler::GameDefault, &e);
        assert!(has_line(&scanning, "Custom: E"), "{scanning}");
        assert!(!scanning.contains("needs an NVIDIA"), "{scanning}");
        // A letter of the row is the current choice, in either case and with
        // blanks (larp reads it so): no extra choice.
        for stored in ["K", "k", " K "] {
            let text = text_for(
                nvidia,
                Some(true),
                LarpUpscaler::GameDefault,
                &FlagState::Value(stored.into()),
            );
            assert!(!text.contains("Custom"), "{stored:?}\n{text}");
        }
        // Blank is as good as not set: the row is shown on NVIDIA only.
        let blank = FlagState::Value("  ".into());
        let text = text_for(
            Some(GpuVendor::Amd),
            Some(true),
            LarpUpscaler::GameDefault,
            &blank,
        );
        assert!(!text.contains("DLSS preset"), "{text}");
        // Off.
        let off = text_for(
            nvidia,
            Some(true),
            LarpUpscaler::GameDefault,
            &FlagState::Off,
        );
        assert!(has_line(&off, "Off (not passed)"), "{off}");
    }

    /// The choices map to the user's flag: the default clears it, a letter
    /// stores that letter; what the flag holds maps back to the choice.
    #[test]
    fn the_dlss_preset_choices_map_to_the_flag_store() {
        assert_eq!(DlssPreset::Default.state(), FlagState::Default);
        for (pick, letter) in [
            (DlssPreset::J, "J"),
            (DlssPreset::K, "K"),
            (DlssPreset::L, "L"),
            (DlssPreset::M, "M"),
        ] {
            assert_eq!(pick.state(), FlagState::Value(letter.to_string()));
            assert_eq!(DlssPreset::of(&pick.state()), pick);
        }
        assert_eq!(DlssPreset::of(&FlagState::Default), DlssPreset::Default);
        assert_eq!(
            DlssPreset::of(&FlagState::Value("E".into())),
            DlssPreset::Extra
        );
        assert_eq!(
            DlssPreset::of(&FlagState::Value("13".into())),
            DlssPreset::Extra,
            "the number of M is not rewritten"
        );
        assert_eq!(DlssPreset::of(&FlagState::Off), DlssPreset::Extra);
        // It is the flag of the Flags page, applied by the launch like any
        // the user set: not a switch the launcher sets itself.
        assert!(crate::larp_flags::valid_name(DLSS_PRESET_FLAG));
        assert!(crate::larp_flags::managed(DLSS_PRESET_FLAG).is_none());
        assert_eq!(crate::larp_flags::owner_of(DLSS_PRESET_FLAG, None), None);
    }

    /// A headless click on a choice of the row comes back as the new state
    /// of the flag, and the row changes nothing else.
    #[test]
    fn clicking_a_dlss_preset_choice_returns_the_new_flag_state() {
        use egui::{Event, PointerButton, RawInput};
        let ctx = egui::Context::default();
        let mut saved = LarpOptions::default();
        let before = saved;
        let run = |ctx: &egui::Context,
                   saved: &mut LarpOptions,
                   preset: &FlagState,
                   events: Vec<Event>|
         -> (Edits, Vec<(String, egui::Pos2, egui::Vec2)>) {
            fn collect(
                shape: &egui::epaint::Shape,
                out: &mut Vec<(String, egui::Pos2, egui::Vec2)>,
            ) {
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
            let mut edits = Edits::default();
            let mut output = ctx.run_ui(
                RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    edits = options(
                        ui,
                        saved,
                        IniView::default(),
                        Some(GpuVendor::Nvidia),
                        Some(true),
                        false,
                        Part::Graphics,
                        preset,
                        None,
                    );
                },
            );
            output.textures_delta.clear();
            let mut texts = Vec::new();
            for clipped in &output.shapes {
                collect(&clipped.shape, &mut texts);
            }
            (edits, texts)
        };
        for (stored, label, want) in [
            (FlagState::Default, "K", FlagState::Value("K".into())),
            (
                FlagState::Value("K".into()),
                "Default (M)",
                FlagState::Default,
            ),
            (
                FlagState::Value("E".into()),
                "L",
                FlagState::Value("L".into()),
            ),
            (
                FlagState::Value("E".into()),
                "Default (M)",
                FlagState::Default,
            ),
            (FlagState::Off, "J", FlagState::Value("J".into())),
        ] {
            // A first pass lays the row out (egui hits last pass's layout).
            let (_, texts) = run(&ctx, &mut saved, &stored, Vec::new());
            let (_, at, size) = texts
                .iter()
                .find(|(text, _, _)| text == label)
                .unwrap_or_else(|| panic!("{label} in {texts:?}"))
                .clone();
            let pos = at + size / 2.0;
            let press = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            let (edits, _) = run(
                &ctx,
                &mut saved,
                &stored,
                vec![Event::PointerMoved(pos), press(true), press(false)],
            );
            assert_eq!(edits.dlss_preset, Some(want), "{stored:?} -> {label}");
            assert!(!edits.launcher && edits.ini.is_empty());
        }
        // Clicking the choice that is already current changes nothing.
        let stored = FlagState::Value("K".into());
        let (_, texts) = run(&ctx, &mut saved, &stored, Vec::new());
        let (_, at, size) = texts
            .iter()
            .find(|(text, _, _)| text == "K")
            .expect("K")
            .clone();
        let pos = at + size / 2.0;
        let press = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let (edits, _) = run(
            &ctx,
            &mut saved,
            &stored,
            vec![Event::PointerMoved(pos), press(true), press(false)],
        );
        assert_eq!(edits.dlss_preset, None);
        assert_eq!(saved, before);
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

    // -- the 120 and 240 caps ---------------------------------------------------

    /// One pass of the FPS row (the Graphics part) over `ini`, with the
    /// launcher's `high` cap and the pointer's `events`; its edits and every
    /// text drawn, with where it is.
    fn fps_pass(
        ctx: &egui::Context,
        ini: &LarpIni,
        high: Option<u32>,
        events: Vec<egui::Event>,
    ) -> (Edits, Vec<(String, egui::Pos2, egui::Vec2)>) {
        row_pass(ctx, &mut LarpOptions::default(), ini, high, events)
    }

    /// [`fps_pass`] over the launcher's own `saved` options.
    fn row_pass(
        ctx: &egui::Context,
        saved: &mut LarpOptions,
        ini: &LarpIni,
        high: Option<u32>,
        events: Vec<egui::Event>,
    ) -> (Edits, Vec<(String, egui::Pos2, egui::Vec2)>) {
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
        let file = IniView {
            ini: Some(ini),
            larp_running: false,
        };
        let mut edits = Edits::default();
        let mut output = ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                edits = options(
                    ui,
                    saved,
                    file,
                    Some(GpuVendor::Nvidia),
                    Some(true),
                    false,
                    Part::Graphics,
                    &FlagState::Default,
                    high,
                );
            },
        );
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut texts);
        }
        (edits, texts)
    }

    /// The Display row offers Borderless fullscreen and Windowed and nothing
    /// else, says what larp does (there is no exclusive fullscreen), shows an
    /// old settings.toml's "Fullscreen" as Borderless, and a pick is the
    /// launcher's own setting (no settings.ini edit).
    #[test]
    fn the_display_row_has_two_choices_and_a_hint_and_picks_are_the_launchers() {
        let ini = LarpIni::parse(&ini_text("default", "default", "default", "default"));
        let ctx = egui::Context::default();
        let mut saved = LarpOptions {
            display: LarpDisplay::Fullscreen,
            ..Default::default()
        };
        row_pass(&ctx, &mut saved, &ini, None, Vec::new());
        let (_, texts) = row_pass(&ctx, &mut saved, &ini, None, Vec::new());
        let row_y = texts
            .iter()
            .find(|(text, _, _)| text == "Display")
            .expect("the row")
            .1
            .y;
        let on_row: Vec<&str> = texts
            .iter()
            .filter(|(_, pos, _)| (pos.y - row_y).abs() < 3.0)
            .map(|(text, _, _)| text.as_str())
            .collect();
        assert_eq!(on_row, ["Display", "Borderless fullscreen", "Windowed"]);
        assert!(!texts.iter().any(|(text, _, _)| text == "Fullscreen"));
        assert!(texts.iter().any(|(text, _, _)| text == DISPLAY_HINT));
        assert_eq!(
            DISPLAY_HINT,
            "larp has no exclusive fullscreen: Borderless covers the whole screen. It applies when the game starts."
        );
        // The old Fullscreen already shows as Borderless: clicking Borderless
        // changes nothing.
        let events = click_in_row(&texts, "Borderless fullscreen", "Display");
        let (edits, _) = row_pass(&ctx, &mut saved, &ini, None, events);
        assert!(!edits.launcher, "it was already the selected one");
        assert_eq!(saved.display, LarpDisplay::Fullscreen, "left as stored");
        // Windowed: the launcher's setting changes, nothing goes to the file.
        row_pass(&ctx, &mut saved, &ini, None, Vec::new());
        let (_, texts) = row_pass(&ctx, &mut saved, &ini, None, Vec::new());
        let events = click_in_row(&texts, "Windowed", "Display");
        let (edits, _) = row_pass(&ctx, &mut saved, &ini, None, events);
        assert!(edits.launcher, "settings.toml has to be saved");
        assert!(edits.ini.is_empty() && edits.frame_rate_high.is_none());
        assert_eq!(saved.display, LarpDisplay::Windowed);
        assert_eq!(saved.to_env()[0].1, "windowed");
        // Back to Borderless.
        row_pass(&ctx, &mut saved, &ini, None, Vec::new());
        let (_, texts) = row_pass(&ctx, &mut saved, &ini, None, Vec::new());
        let events = click_in_row(&texts, "Borderless fullscreen", "Display");
        let (edits, _) = row_pass(&ctx, &mut saved, &ini, None, events);
        assert!(edits.launcher);
        assert_eq!(saved.display, LarpDisplay::Borderless);
        assert_eq!(saved.to_env()[0].1, "borderless");
    }

    /// The pointer pressed and released on the middle of the `label` that sits
    /// on the same line as the FPS row's `anchor` text.
    fn click_in_row(
        texts: &[(String, egui::Pos2, egui::Vec2)],
        label: &str,
        anchor: &str,
    ) -> Vec<egui::Event> {
        let row_y = texts
            .iter()
            .find(|(text, _, _)| text == anchor)
            .unwrap_or_else(|| panic!("{anchor} in {texts:?}"))
            .1
            .y;
        let (_, at, size) = texts
            .iter()
            .find(|(text, pos, _)| text == label && (pos.y - row_y).abs() < 3.0)
            .unwrap_or_else(|| panic!("{label} in the row of {anchor}: {texts:?}"));
        let pos = *at + *size / 2.0;
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        vec![egui::Event::PointerMoved(pos), press(true), press(false)]
    }

    /// The row's choices are larp's four and 120 and 240; only larp's four are
    /// settings.ini values.
    #[test]
    fn the_fps_row_offers_120_and_240_and_the_file_never_gets_them() {
        let labels: Vec<&str> = FpsChoice::ALL.iter().map(|c| c.label()).collect();
        assert_eq!(labels, ["Game default", "30", "40", "60", "120", "240"]);
        let ini = LarpIni::parse(&ini_text("default", "default", "default", "default"));
        let ctx = egui::Context::default();
        let (_, texts) = fps_pass(&ctx, &ini, None, Vec::new());
        for label in &labels {
            assert!(texts.iter().any(|(text, _, _)| text == label), "{label}");
        }
        assert!(
            !texts.iter().any(|(text, _, _)| text == FPS_HIGH_HINT),
            "no hint without a high cap"
        );
        // The six choices sit on one line, left to right in order, and fit the
        // row of the standard 980 px window (its value column is about 780 px).
        let row_y = texts
            .iter()
            .find(|(text, _, _)| text == "FPS cap")
            .expect("the row")
            .1
            .y;
        let spots: Vec<(f32, f32)> = labels
            .iter()
            .map(|label| {
                let (_, at, size) = texts
                    .iter()
                    .find(|(text, pos, _)| text == label && (pos.y - row_y).abs() < 3.0)
                    .unwrap_or_else(|| panic!("{label} on the FPS row: {texts:?}"));
                (at.x, at.x + size.x)
            })
            .collect();
        assert!(
            spots.windows(2).all(|pair| pair[0].1 <= pair[1].0),
            "in order, not overlapping: {spots:?}"
        );
        let span = spots[5].1 - spots[0].0;
        assert!(span < 560.0, "the six choices span {span} px: {spots:?}");
        // What the row shows: the high cap whenever one is set, whatever the
        // file holds; a stored value that is neither is not one.
        assert_eq!(
            FpsChoice::of(LarpFpsCap::Fps60, Some(120)),
            FpsChoice::Fps120
        );
        assert_eq!(
            FpsChoice::of(LarpFpsCap::GameDefault, Some(240)),
            FpsChoice::Fps240
        );
        assert_eq!(
            FpsChoice::of(LarpFpsCap::Fps60, None),
            FpsChoice::Cap(LarpFpsCap::Fps60)
        );
        assert_eq!(
            FpsChoice::of(LarpFpsCap::Fps60, Some(77)),
            FpsChoice::Cap(LarpFpsCap::Fps60)
        );
        // Only larp's own caps have a settings.ini value.
        let ini_values: Vec<&str> = LarpFpsCap::ALL.iter().map(|c| c.ini_value()).collect();
        assert_eq!(ini_values, ["default", "30", "40", "60"]);
        assert_eq!(
            FpsChoice::ALL.map(FpsChoice::high),
            [None, None, None, None, Some(120), Some(240)]
        );
        // The file itself refuses them.
        let mut file = LarpIni::parse(&ini_text("default", "default", "default", "default"));
        for value in ["120", "240"] {
            assert!(file.set("frame_rate", value).is_err(), "{value}");
        }
        assert_eq!(file.get("frame_rate"), Some("default"));
    }

    /// Picking 120 stores it in the launcher and edits no file; the hint shows;
    /// picking 60 afterwards clears it and writes the file as it always did.
    #[test]
    fn picking_120_sets_the_high_cap_and_no_ini_edit_and_picking_60_undoes_it() {
        let ini = LarpIni::parse(&ini_text("default", "default", "default", "default"));
        let ctx = egui::Context::default();
        // Lay the row out, then click 120.
        fps_pass(&ctx, &ini, None, Vec::new());
        let (_, texts) = fps_pass(&ctx, &ini, None, Vec::new());
        let events = click_in_row(&texts, "120", "FPS cap");
        let (edits, _) = fps_pass(&ctx, &ini, None, events);
        assert_eq!(edits.frame_rate_high, Some(Some(120)));
        assert!(
            edits.ini.is_empty(),
            "nothing for settings.ini: {:?}",
            edits.ini
        );
        assert!(!edits.launcher && edits.dlss_preset.is_none());
        // With it set the hint is drawn; clicking the current choice again
        // changes nothing.
        fps_pass(&ctx, &ini, Some(120), Vec::new());
        let (_, texts) = fps_pass(&ctx, &ini, Some(120), Vec::new());
        assert!(
            texts.iter().any(|(text, _, _)| text == FPS_HIGH_HINT),
            "{texts:?}"
        );
        let events = click_in_row(&texts, "120", "FPS cap");
        let (again, _) = fps_pass(&ctx, &ini, Some(120), events);
        assert_eq!(again.frame_rate_high, None);
        assert!(again.ini.is_empty());
        // 240 from 120: the other high cap, still no file edit.
        let events = click_in_row(&texts, "240", "FPS cap");
        let (edits, _) = fps_pass(&ctx, &ini, Some(120), events);
        assert_eq!(edits.frame_rate_high, Some(Some(240)));
        assert!(edits.ini.is_empty());
        // 60 afterwards: the cap is cleared and the file is written as today.
        let events = click_in_row(&texts, "60", "FPS cap");
        let (edits, _) = fps_pass(&ctx, &ini, Some(120), events);
        assert_eq!(edits.frame_rate_high, Some(None));
        assert_eq!(edits.ini, [("frame_rate", "60".to_string())]);
        // When the file already holds 60, only the cap is cleared.
        let sixty = LarpIni::parse(&ini_text("60", "default", "default", "default"));
        let ctx = egui::Context::default();
        fps_pass(&ctx, &sixty, Some(240), Vec::new());
        let (_, texts) = fps_pass(&ctx, &sixty, Some(240), Vec::new());
        let events = click_in_row(&texts, "60", "FPS cap");
        let (edits, _) = fps_pass(&ctx, &sixty, Some(240), events);
        assert_eq!(edits.frame_rate_high, Some(None));
        assert!(edits.ini.is_empty(), "{:?}", edits.ini);
        // A stored value that is not 120 or 240 shows the file's cap, no hint.
        let ctx = egui::Context::default();
        fps_pass(&ctx, &sixty, Some(77), Vec::new());
        let (_, texts) = fps_pass(&ctx, &sixty, Some(77), Vec::new());
        assert!(!texts.iter().any(|(text, _, _)| text == FPS_HIGH_HINT));
    }

    /// Through `graphics_options` with a real settings.ini behind it: the
    /// launcher keeps 120, the file stays as it was; 60 clears it and lands in
    /// the file. Nothing of 120 or 240 is ever in the file.
    #[test]
    fn the_launch_tab_stores_120_in_the_launcher_and_writes_only_larps_own_caps() {
        use super::super::larp_ini::tests as ini_tests;
        let text = ini_tests::fixture("\n");
        let mut world = ini_tests::world(Some(&text));
        let mut session = ini_tests::session_for(&world);
        let ctx = egui::Context::default();
        let mut pass = |world: &mut ini_tests::World, events: Vec<egui::Event>| {
            let mut saved = false;
            let mut texts = Vec::new();
            fn collect(
                shape: &egui::epaint::Shape,
                out: &mut Vec<(String, egui::Pos2, egui::Vec2)>,
            ) {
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
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    saved = graphics_options(
                        ui,
                        &mut world.settings,
                        &mut session,
                        false,
                        Some(GpuVendor::Nvidia),
                        Some(true),
                        Part::Graphics,
                    );
                },
            );
            output.textures_delta.clear();
            for clipped in &output.shapes {
                collect(&clipped.shape, &mut texts);
            }
            (saved, texts)
        };
        pass(&mut world, Vec::new());
        let (_, texts) = pass(&mut world, Vec::new());
        assert_eq!(world.settings.larp_frame_rate_high, None);
        // 120: the launcher's settings are to be saved, the file is untouched.
        let events = click_in_row(&texts, "120", "FPS cap");
        let (saved, _) = pass(&mut world, events);
        assert!(saved, "settings.toml has to be saved");
        assert_eq!(world.settings.larp_frame_rate_high, Some(120));
        assert_eq!(std::fs::read_to_string(&world.ini).expect("read"), text);
        assert!(
            !world
                .ini
                .with_file_name(super::super::larp_ini::BACKUP_NAME)
                .exists(),
            "no write, so no backup either"
        );
        // 60: cleared in the launcher, written to the file.
        pass(&mut world, Vec::new());
        let (_, texts) = pass(&mut world, Vec::new());
        let events = click_in_row(&texts, "60", "FPS cap");
        let (saved, _) = pass(&mut world, events);
        assert!(saved);
        assert_eq!(world.settings.larp_frame_rate_high, None);
        let after = LarpIni::parse(&std::fs::read_to_string(&world.ini).expect("read"));
        assert_eq!(after.get("frame_rate"), Some("60"));
        // 240 and back to the game's own: the file never held 120 or 240.
        pass(&mut world, Vec::new());
        let (_, texts) = pass(&mut world, Vec::new());
        let events = click_in_row(&texts, "240", "FPS cap");
        pass(&mut world, events);
        assert_eq!(world.settings.larp_frame_rate_high, Some(240));
        let now = LarpIni::parse(&std::fs::read_to_string(&world.ini).expect("read"));
        assert_eq!(now.get("frame_rate"), Some("60"), "240 left the file alone");
        assert!(
            !std::fs::read_to_string(&world.ini)
                .expect("read")
                .lines()
                .any(|line| line.starts_with("frame_rate")
                    && (line.contains("120") || line.contains("240")))
        );
    }

    #[test]
    fn standalone_import_banner_imports_newer_saves_and_backs_up_existing_shared_saves() {
        let dir = tempfile::tempdir().expect("temp");
        let shared = dir.path().join("shared");
        let shared_saves = shared.join("7952987A").join("saves");
        std::fs::create_dir_all(&shared_saves).expect("shared");
        std::fs::write(shared_saves.join("slot0.bin"), b"older").expect("older");
        std::thread::sleep(Duration::from_millis(25));

        let standalone = dir.path().join("darner_standalone");
        let standalone_saves = standalone.join("7952987A").join("saves");
        std::fs::create_dir_all(&standalone_saves).expect("standalone");
        std::fs::write(standalone_saves.join("slot0.bin"), b"newer-standalone").expect("newer");

        let backups = dir.path().join("backups");
        let mut state = StandaloneImportState::default();
        state.refresh_from(&[("Darner", standalone)], &shared);
        assert_eq!(state.found.len(), 1);
        assert_eq!(state.found[0].source_name, "Darner");

        let mut settings = Settings::default();
        let ctx = egui::Context::default();
        let mut texts = Vec::new();
        let mut clicked = false;
        let run_once = |ctx: &egui::Context,
                        events: Vec<egui::Event>,
                        state: &mut StandaloneImportState,
                        settings: &mut Settings| {
            let mut saved = false;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    saved = standalone_import_banner(
                        ui,
                        state,
                        settings,
                        Some(&shared),
                        &backups,
                        false,
                    );
                },
            );
            out.textures_delta.clear();
            let mut found = Vec::new();
            fn walk(s: &egui::epaint::Shape, out: &mut Vec<(String, egui::Rect)>) {
                match s {
                    egui::epaint::Shape::Text(t) => {
                        out.push((t.galley.text().to_string(), egui::Rect::from_min_size(t.pos, t.galley.size())));
                    }
                    egui::epaint::Shape::Vec(v) => v.iter().for_each(|c| walk(c, out)),
                    _ => {}
                }
            }
            for c in &out.shapes {
                walk(&c.shape, &mut found);
            }
            (saved, found)
        };

        for _ in 0..2 {
            let (s, t) = run_once(&ctx, Vec::new(), &mut state, &mut settings);
            clicked |= s;
            texts = t;
        }
        assert!(!clicked);
        let (_, rect) = texts
            .iter()
            .find(|(text, _)| text == "Import newest save")
            .expect("import button present");
        let pos = rect.center();
        let events = vec![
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
        ];
        let (saved, _) = run_once(&ctx, events, &mut state, &mut settings);
        assert!(saved);
        assert_eq!(
            std::fs::read(shared_saves.join("slot0.bin")).expect("imported"),
            b"newer-standalone"
        );
        assert!(settings.last_backup.is_some());
        assert!(backups.read_dir().expect("backups").next().is_some());
    }

    #[test]
    fn port_sub_tabs_and_port_graphics_options_work_without_ini_file() {
        assert_eq!(PortSubTab::tabs(false)[1].1, "Setup");
        assert_eq!(PortSubTab::tabs(true)[1].1, "Setup (update)");

        let ctx = egui::Context::default();
        let mut settings = Settings::default();
        let mut session = IniSession::default();
        let tmp = tempfile::tempdir().expect("temp dir");
        let title = graphics_card_title(
            &settings,
            &[crate::gpu::AdapterInfo {
                name: "NVIDIA GeForce RTX 4090".into(),
                vendor_id: 0x10DE,
                device_id: 0x2684,
                dedicated_vram_bytes: 24 * 1024 * 1024 * 1024,
                luid: 1,
                is_hardware: true,
                sm66: true,
                mesh_shaders: true,
                note: String::new(),
            }],
        );
        assert_eq!(title, "Graphics \u{2014} NVIDIA GeForce RTX 4090");

        let mut texts = Vec::new();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            port_graphics_options(
                ui,
                &mut settings,
                &mut session,
                "darner",
                "Darner",
                tmp.path(),
                false,
                Some(GpuVendor::Nvidia),
                Some(true),
                Part::Graphics,
            );
            port_graphics_options(
                ui,
                &mut settings,
                &mut session,
                "darner",
                "Darner",
                tmp.path(),
                false,
                Some(GpuVendor::Nvidia),
                Some(true),
                Part::Memory,
            );
        });
        output.textures_delta.clear();
        fn walk(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(t) => out.push(t.galley.text().to_owned()),
                egui::epaint::Shape::Vec(v) => {
                    for x in v {
                        walk(x, out);
                    }
                }
                _ => {}
            }
        }
        for c in output.shapes {
            walk(&c.shape, &mut texts);
        }
        assert!(texts.iter().any(|t| t == "Display"));
        assert!(texts.iter().any(|t| t == "FPS cap"));
        assert!(texts.iter().any(|t| t == "Upscaler"));
        assert!(texts.iter().any(|t| t == "Profile"));
        assert!(texts.iter().any(|t| t == "Textures"));
        assert!(texts.iter().any(|t| t == "Quiet logs"));
        assert!(texts
            .iter()
            .any(|t| t.contains("Launch once so Darner creates settings.ini")));
    }
}
