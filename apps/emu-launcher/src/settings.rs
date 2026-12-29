//! The launcher's typed settings, persisted as TOML in the base folder
//! (`<Documents>\emu-launcher\settings.toml`): the game's place, larp's
//! place and options, and what the launcher itself does.
//!
//! The base folder also holds the logs (`logs\<emulator>\`). A first start
//! reads the settings the earlier launchers left (never touching them) and
//! copies their logs over ([`load`], [`migrate_logs`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::gpu::AdapterInfo;

pub mod larp_flags_tab;
pub mod larp_ini;
pub mod larp_settings_tab;
pub mod larp_ui;

/// Which GPU the launch is for (it picks the vendor's Graphics options).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub enum Adapter {
    /// The launcher's own pick (its high-performance SM 6.6 preference).
    #[default]
    Auto,
    /// A launcher-detected adapter, by LUID.
    Luid(u64),
}

/// How larp's window starts (`LARP_DISPLAY_MODE`). Always passed. larp has two
/// modes: `windowed` and `borderless` (which covers the whole screen). It
/// accepts `fullscreen` and `exclusive` too but treats them as borderless, so
/// there is no exclusive fullscreen to offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LarpDisplay {
    #[default]
    Borderless,
    /// What earlier launchers stored for their "Fullscreen" choice. Kept only
    /// so an old settings.toml still loads: it is shown and passed as
    /// borderless ([`LarpDisplay::normalized`]).
    Fullscreen,
    Windowed,
}

impl LarpDisplay {
    /// The choices the Display row offers.
    pub const ALL: [LarpDisplay; 2] = [LarpDisplay::Borderless, LarpDisplay::Windowed];

    /// The mode this really is: the old Fullscreen is Borderless.
    pub fn normalized(self) -> LarpDisplay {
        match self {
            LarpDisplay::Fullscreen => LarpDisplay::Borderless,
            other => other,
        }
    }

    pub fn label(self) -> &'static str {
        match self.normalized() {
            LarpDisplay::Windowed => "Windowed",
            _ => "Borderless fullscreen",
        }
    }

    /// The value of `LARP_DISPLAY_MODE`.
    pub fn env_value(self) -> &'static str {
        match self.normalized() {
            LarpDisplay::Windowed => "windowed",
            _ => "borderless",
        }
    }
}

/// The caps above 60 the launcher offers on its own ([`Settings::larp_frame_rate_high`]).
/// larp's settings.ini lists only `default`, 30, 40 and 60 for `frame_rate`,
/// so these never go there: the launch passes `LARP_FRAME_RATE` instead.
pub const HIGH_FPS_CAPS: [u32; 2] = [120, 240];

/// larp's frame-rate cap (`LARP_FRAME_RATE`); the game's own offers 30, 40
/// and 60 (and settings.ini's `frame_rate` takes only those, see
/// [`HIGH_FPS_CAPS`] for the rest).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LarpFpsCap {
    /// Nothing is passed: larp's own menu (F10) decides.
    #[default]
    GameDefault,
    Fps30,
    Fps40,
    Fps60,
}

impl LarpFpsCap {
    /// The value in larp's settings.ini (`frame_rate`).
    pub fn ini_value(self) -> &'static str {
        match self {
            LarpFpsCap::GameDefault => "default",
            LarpFpsCap::Fps30 => "30",
            LarpFpsCap::Fps40 => "40",
            LarpFpsCap::Fps60 => "60",
        }
    }

    /// The choice a settings.ini value is.
    pub fn from_ini(value: &str) -> Option<LarpFpsCap> {
        LarpFpsCap::ALL
            .into_iter()
            .find(|choice| choice.ini_value().eq_ignore_ascii_case(value))
    }

    pub const ALL: [LarpFpsCap; 4] = [
        LarpFpsCap::GameDefault,
        LarpFpsCap::Fps30,
        LarpFpsCap::Fps40,
        LarpFpsCap::Fps60,
    ];

    pub fn label(self) -> &'static str {
        match self {
            LarpFpsCap::GameDefault => "Game default",
            LarpFpsCap::Fps30 => "30",
            LarpFpsCap::Fps40 => "40",
            LarpFpsCap::Fps60 => "60",
        }
    }
}

/// larp's upscaler (`LARP_UPSCALER`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LarpUpscaler {
    /// Nothing is passed: larp picks DLSS where the card has it, else FSR.
    #[default]
    GameDefault,
    Fsr,
    /// NVIDIA only (larp falls back to the title's own upscaler elsewhere).
    Dlss,
    Off,
}

impl LarpUpscaler {
    /// The value in larp's settings.ini (`upscaler`).
    pub fn ini_value(self) -> &'static str {
        match self {
            LarpUpscaler::GameDefault => "default",
            LarpUpscaler::Fsr => "fsr",
            LarpUpscaler::Dlss => "dlss",
            LarpUpscaler::Off => "off",
        }
    }

    /// The choice a settings.ini value is.
    pub fn from_ini(value: &str) -> Option<LarpUpscaler> {
        LarpUpscaler::ALL
            .into_iter()
            .find(|choice| choice.ini_value().eq_ignore_ascii_case(value))
    }

    pub const ALL: [LarpUpscaler; 4] = [
        LarpUpscaler::GameDefault,
        LarpUpscaler::Fsr,
        LarpUpscaler::Dlss,
        LarpUpscaler::Off,
    ];

    pub fn label(self) -> &'static str {
        match self {
            LarpUpscaler::GameDefault => "Auto (DLSS on NVIDIA, else FSR)",
            LarpUpscaler::Fsr => "FSR",
            LarpUpscaler::Dlss => "DLSS",
            LarpUpscaler::Off => "Off",
        }
    }

    pub fn needs_nvidia(self) -> bool {
        self == LarpUpscaler::Dlss
    }

    /// The label on a card of `vendor` (`None`: not known yet): the Auto
    /// entry says what Auto does there.
    pub fn label_on(self, vendor: Option<GpuVendor>) -> &'static str {
        match (self, vendor) {
            (LarpUpscaler::GameDefault, Some(GpuVendor::Amd)) => "Auto (FSR)",
            (LarpUpscaler::GameDefault, Some(GpuVendor::Nvidia)) => "Auto (DLSS)",
            _ => self.label(),
        }
    }
}

/// larp's upscaler quality, as the render scale larp reads
/// (`LARP_UPSCALER_SCALE`, a number in 0.33..=1.0).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LarpUpscalerQuality {
    /// Nothing is passed: larp's own default (performance, 0.5).
    #[default]
    GameDefault,
    Quality,
    Balanced,
    Performance,
    UltraPerformance,
}

impl LarpUpscalerQuality {
    /// The value in larp's settings.ini (`upscaler_mode`).
    pub fn ini_value(self) -> &'static str {
        match self {
            LarpUpscalerQuality::GameDefault => "default",
            LarpUpscalerQuality::Quality => "quality",
            LarpUpscalerQuality::Balanced => "balanced",
            LarpUpscalerQuality::Performance => "performance",
            LarpUpscalerQuality::UltraPerformance => "ultra performance",
        }
    }

    /// The choice a settings.ini value is.
    pub fn from_ini(value: &str) -> Option<LarpUpscalerQuality> {
        LarpUpscalerQuality::ALL
            .into_iter()
            .find(|choice| choice.ini_value().eq_ignore_ascii_case(value))
    }

    pub const ALL: [LarpUpscalerQuality; 5] = [
        LarpUpscalerQuality::GameDefault,
        LarpUpscalerQuality::Quality,
        LarpUpscalerQuality::Balanced,
        LarpUpscalerQuality::Performance,
        LarpUpscalerQuality::UltraPerformance,
    ];

    pub fn label(self) -> &'static str {
        match self {
            LarpUpscalerQuality::GameDefault => "Game default (performance)",
            LarpUpscalerQuality::Quality => "Quality",
            LarpUpscalerQuality::Balanced => "Balanced",
            LarpUpscalerQuality::Performance => "Performance",
            LarpUpscalerQuality::UltraPerformance => "Ultra performance",
        }
    }
}

/// larp's frame generation (`LARP_FRAME_GENERATION`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LarpFrameGen {
    /// Nothing is passed: larp's own menu (F10) decides.
    #[default]
    GameDefault,
    Off,
    X2,
    /// NVIDIA only: FSR makes one picture, so 3x needs DLSS.
    X3,
    /// NVIDIA only, like 3x.
    X4,
}

impl LarpFrameGen {
    /// The value in larp's settings.ini (`frame_generation`).
    pub fn ini_value(self) -> &'static str {
        match self {
            LarpFrameGen::GameDefault => "default",
            LarpFrameGen::Off => "off",
            LarpFrameGen::X2 => "2x",
            LarpFrameGen::X3 => "3x",
            LarpFrameGen::X4 => "4x",
        }
    }

    /// The choice a settings.ini value is.
    pub fn from_ini(value: &str) -> Option<LarpFrameGen> {
        LarpFrameGen::ALL
            .into_iter()
            .find(|choice| choice.ini_value().eq_ignore_ascii_case(value))
    }

    pub const ALL: [LarpFrameGen; 5] = [
        LarpFrameGen::GameDefault,
        LarpFrameGen::Off,
        LarpFrameGen::X2,
        LarpFrameGen::X3,
        LarpFrameGen::X4,
    ];

    pub fn label(self) -> &'static str {
        match self {
            LarpFrameGen::GameDefault => "Game default",
            LarpFrameGen::Off => "Off",
            LarpFrameGen::X2 => "2x",
            LarpFrameGen::X3 => "3x",
            LarpFrameGen::X4 => "4x",
        }
    }

    pub fn needs_nvidia(self) -> bool {
        matches!(self, LarpFrameGen::X3 | LarpFrameGen::X4)
    }
}

/// NVIDIA Reflex (`LARP_REFLEX`, read by larp by the choice's text). NVIDIA
/// cards only: a launch on any other card never passes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LarpReflex {
    /// Nothing is passed: larp's own menu (F10) decides.
    #[default]
    GameDefault,
    Off,
    On,
    Boost,
}

impl LarpReflex {
    /// The value in larp's settings.ini (`reflex`).
    pub fn ini_value(self) -> &'static str {
        match self {
            LarpReflex::GameDefault => "default",
            LarpReflex::Off => "off",
            LarpReflex::On => "on",
            LarpReflex::Boost => "boost",
        }
    }

    /// The choice a settings.ini value is.
    pub fn from_ini(value: &str) -> Option<LarpReflex> {
        LarpReflex::ALL
            .into_iter()
            .find(|choice| choice.ini_value().eq_ignore_ascii_case(value))
    }

    pub const ALL: [LarpReflex; 4] = [
        LarpReflex::GameDefault,
        LarpReflex::Off,
        LarpReflex::On,
        LarpReflex::Boost,
    ];

    pub fn label(self) -> &'static str {
        match self {
            LarpReflex::GameDefault => "Game default",
            LarpReflex::Off => "Off",
            LarpReflex::On => "On",
            LarpReflex::Boost => "Boost",
        }
    }
}

/// larp's console profile (`larp run … --console series-x|series-s`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LarpProfile {
    /// larp's own default: 4K output (FSR from 1080p at Performance).
    #[default]
    SeriesX,
    /// 1080p output and much lower memory use.
    SeriesS,
}

impl LarpProfile {
    pub const ALL: [LarpProfile; 2] = [LarpProfile::SeriesX, LarpProfile::SeriesS];

    pub fn label(self) -> &'static str {
        match self {
            LarpProfile::SeriesX => "Series X (4K output)",
            LarpProfile::SeriesS => "Series S (1080p, less VRAM)",
        }
    }
}

/// The texture memory choice. `Optimized` is larp's `texture_detail` one level
/// down (written to its settings.ini; one level down cuts about three
/// quarters off the nearest textures' memory) and nothing else: the launcher
/// never passes a stream budget, larp's own automatic one sizes the streaming
/// pool on every card (a starved budget leaves textures missing or blurry and
/// can crash). `Quality` leaves `texture_detail` at `default`; larp's menu
/// (F10) decides from there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LarpTextures {
    #[default]
    Quality,
    Optimized,
}

impl LarpTextures {
    /// The value in larp's settings.ini (`texture_detail`): Quality leaves
    /// it at `default`, Optimized is one level down.
    pub fn ini_value(self) -> &'static str {
        match self {
            LarpTextures::Quality => "default",
            LarpTextures::Optimized => "1 level down",
        }
    }

    /// The choice a settings.ini `texture_detail` value shows as: one or two
    /// levels down is Optimized; `default` and `full` are Quality. Anything
    /// else (not a value larp lists) is `None`.
    pub fn from_ini(value: &str) -> Option<LarpTextures> {
        match value.to_ascii_lowercase().as_str() {
            "default" | "full" => Some(LarpTextures::Quality),
            "1 level down" | "2 levels down" => Some(LarpTextures::Optimized),
            _ => None,
        }
    }

    pub const ALL: [LarpTextures; 2] = [LarpTextures::Quality, LarpTextures::Optimized];

    pub fn label(self) -> &'static str {
        match self {
            LarpTextures::Quality => "Quality textures",
            LarpTextures::Optimized => "Optimized textures (less VRAM)",
        }
    }
}

/// The launcher's larp options. Display, the profile and quiet logs are the
/// launcher's own (environment and arguments of the launch). The frame rate,
/// upscaler, its quality, frame generation, Reflex and textures are larp's
/// own settings (`settings.ini`, see `larp_ini`); their fields here are only
/// a migration source: values saved by an earlier launcher are written into
/// that file once and these fields go back to their defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LarpOptions {
    pub display: LarpDisplay,
    pub fps_cap: LarpFpsCap,
    pub upscaler: LarpUpscaler,
    pub upscaler_quality: LarpUpscalerQuality,
    pub frame_generation: LarpFrameGen,
    /// NVIDIA Reflex, NVIDIA cards only (migration source).
    #[serde(default)]
    pub reflex: LarpReflex,
    /// The console profile (`--console`).
    #[serde(default)]
    pub profile: LarpProfile,
    /// The texture memory preset (migration source; the launch reads the
    /// file's `texture_detail` and passes no argument for either choice).
    #[serde(default)]
    pub textures: LarpTextures,
    /// Only warnings and errors in the log (`LARP_LOG=warn`).
    #[serde(default)]
    pub quiet_logs: bool,
}

impl LarpOptions {
    /// The arguments after `run <exe> --execute` these options ask for:
    /// `--console series-s` for the Series S profile (Series X is larp's
    /// default and passes nothing). Never a `--stream-budget`, whatever the
    /// textures choice: larp's own automatic budget decides.
    pub fn to_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if self.profile == LarpProfile::SeriesS {
            args.push("--console".to_string());
            args.push("series-s".to_string());
        }
        args
    }

    /// The `LARP_*` environment these options ask for, in a fixed order: the
    /// display mode (always), then `LARP_LOG=warn` with quiet logs. The
    /// frame rate, upscaler, its quality, frame generation, Reflex and
    /// texture detail are not here: they live in larp's own `settings.ini`
    /// (`larp_ini`), so the F10 menu stays free to change them.
    pub fn to_env(&self) -> Vec<(String, String)> {
        let mut env: Vec<(String, String)> = Vec::new();
        let mut set = |key: &str, value: &str| env.push((key.to_string(), value.to_string()));
        set("LARP_DISPLAY_MODE", self.display.env_value());
        if self.quiet_logs {
            set("LARP_LOG", "warn");
        }
        env
    }
}

/// The make of a graphics card, as far as the Graphics settings care.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuVendor {
    Amd,
    Nvidia,
    Intel,
    Other,
}

impl GpuVendor {
    /// The vendor of a PCI vendor ID (0x1002 AMD, 0x10DE NVIDIA, 0x8086
    /// Intel).
    pub fn from_vendor_id(vendor_id: u32) -> GpuVendor {
        match vendor_id {
            0x1002 => GpuVendor::Amd,
            0x10DE => GpuVendor::Nvidia,
            0x8086 => GpuVendor::Intel,
            _ => GpuVendor::Other,
        }
    }
}

/// The adapter a launch would use: the one chosen by LUID in the settings
/// (when it is still detected), else the launcher's recommended one
/// ([`crate::gpu::pick_recommended`]), else the first hardware adapter.
/// `None` with no adapter at all (the scan is running or found nothing).
pub fn active_adapter<'a>(
    settings: &Settings,
    adapters: &'a [AdapterInfo],
) -> Option<&'a AdapterInfo> {
    if let Adapter::Luid(luid) = settings.adapter
        && let Some(chosen) = adapters.iter().find(|adapter| adapter.luid == luid)
    {
        return Some(chosen);
    }
    crate::gpu::pick_recommended(adapters)
        .and_then(|index| adapters.get(index))
        .or_else(|| adapters.iter().find(|adapter| adapter.is_hardware))
}

/// The make of [`active_adapter`]; `None` with no adapter.
pub fn active_vendor(settings: &Settings, adapters: &[AdapterInfo]) -> Option<GpuVendor> {
    active_adapter(settings, adapters).map(|adapter| GpuVendor::from_vendor_id(adapter.vendor_id))
}

/// Whether a detected hardware adapter is an NVIDIA one (DLSS, and frame
/// generation beyond 2x, need one).
pub fn has_nvidia_adapter(adapters: &[AdapterInfo]) -> bool {
    adapters
        .iter()
        .any(|adapter| adapter.is_hardware && adapter.vendor_id == 0x10DE)
}

/// A cheap settings check: `Warn` — the launch still happens; `Block` —
/// the launch would fail.
#[derive(Debug, Clone, PartialEq)]
pub struct Issue {
    pub field: &'static str,
    pub message: String,
    pub severity: Severity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Warn,
    Block,
}

/// Which build of larp to install from its releases: the AMD one (made for
/// AMD Radeon cards), the Intel Arc one (made for Intel Arc cards) or the
/// standard one (NVIDIA and everything else).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LarpBuild {
    /// The AMD build on an AMD card, the Intel Arc one on an Intel card, else
    /// the standard one.
    #[default]
    Auto,
    Amd,
    Arc,
    Standard,
}

impl LarpBuild {
    pub const ALL: [LarpBuild; 4] = [
        LarpBuild::Auto,
        LarpBuild::Amd,
        LarpBuild::Arc,
        LarpBuild::Standard,
    ];

    /// The choice's label (`Auto` says what it resolves to elsewhere).
    pub fn label(self) -> &'static str {
        match self {
            LarpBuild::Auto => "Automatic",
            LarpBuild::Amd => "AMD",
            LarpBuild::Arc => "Intel Arc",
            LarpBuild::Standard => "Standard (NVIDIA and others)",
        }
    }

    /// The build this choice means for a GPU of `vendor` (`None`: not known
    /// yet, which is the standard build).
    pub fn resolve(self, vendor: Option<GpuVendor>) -> crate::larp_release::Flavor {
        use crate::larp_release::Flavor;
        match self {
            LarpBuild::Amd => Flavor::Amd,
            LarpBuild::Arc => Flavor::Arc,
            LarpBuild::Standard => Flavor::Standard,
            LarpBuild::Auto => match vendor {
                Some(GpuVendor::Amd) => Flavor::Amd,
                Some(GpuVendor::Intel) => Flavor::Arc,
                _ => Flavor::Standard,
            },
        }
    }
}

/// The launcher's settings. All fields default, so a file from an older
/// or newer launcher loads (keys that are no longer there are ignored).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The folder the game lives in; the executable inside is found by
    /// [`resolve_game_exe`] (the title's own name first, then `Files\`,
    /// then the largest non-runtime `.exe`).
    pub game_dir: Option<PathBuf>,
    /// A direct override of the game executable.
    pub game_exe: Option<PathBuf>,
    /// Which GPU the launch is for; the vendor decides which Graphics
    /// options show.
    pub adapter: Adapter,
    /// End the launcher once the game is up: its video memory goes back
    /// to the card for the game. The launch writes its output to a log file;
    /// the window stays open for the first 10 s (a launch that ends in that
    /// time is explained instead of lost), then closes and leaves the game
    /// running (no live log, no Stop button).
    #[serde(default = "default_true")]
    pub close_on_launch: bool,
    /// Where `larp.exe` is. `None`: inside larp's home,
    /// `<Documents>\emu-launcher\larp` (`bin\larp.exe`, else
    /// `target\release\larp.exe`).
    pub larp_exe: Option<PathBuf>,
    /// larp's git clone, for updating it. `None`: found from larp.exe (its
    /// repo root), else larp's home when that is a clone.
    pub larp_repo: Option<PathBuf>,
    /// Which release build of larp to install.
    pub larp_build: LarpBuild,
    /// Where larp is installed. `None`: `<Documents>\emu-launcher\larp`
    /// ([`larp_home`]).
    pub larp_home: Option<PathBuf>,
    /// When the last update check ran (unix seconds).
    pub larp_last_check: Option<u64>,
    /// Where VODKA is installed. `None`: `<Documents>\emu-launcher\vodka`
    /// ([`vodka_home`]).
    #[serde(default)]
    pub vodka_home: Option<PathBuf>,
    /// When the last VODKA update check ran (unix seconds).
    #[serde(default)]
    pub vodka_last_check: Option<u64>,
    /// Where Darner is installed. `None`: `<Documents>\emu-launcher\darner`
    /// ([`darner_home`]).
    #[serde(default)]
    pub darner_home: Option<PathBuf>,
    /// When the last Darner update check ran (unix seconds).
    #[serde(default)]
    pub darner_last_check: Option<u64>,
    /// Where larp-amd is installed. `None`: `<Documents>\emu-launcher\larp-amd`
    /// ([`larp_amd_home`]).
    #[serde(default)]
    pub larp_amd_home: Option<PathBuf>,
    /// When the last larp-amd update check ran (unix seconds).
    #[serde(default)]
    pub larp_amd_last_check: Option<u64>,
    /// Where MiniXS is installed. `None`: `<Documents>\emu-launcher\minixs`
    /// ([`minixs_home`]).
    #[serde(default)]
    pub minixs_home: Option<PathBuf>,
    /// When the last MiniXS update check ran (unix seconds).
    #[serde(default)]
    pub minixs_last_check: Option<u64>,
    /// Look for larp updates by itself (every six hours).
    #[serde(default = "default_true")]
    pub larp_auto_check: bool,
    /// Offer larp's release candidates (test builds) of the chosen build. A
    /// build with no stable release at all (Intel Arc for now) gets its test
    /// builds either way.
    pub larp_prereleases: bool,
    /// The one-time carry-over of the release-candidate choice to every build
    /// has been looked at ([`carry_over_prereleases`]): before it, the AMD build
    /// got its test builds whatever the choice was. Missing from a file of an
    /// older launcher (so off there), on for new settings.
    #[serde(default)]
    pub larp_prereleases_every_build: bool,
    /// larp's one-time NVIDIA driver setup was declined for good ("Don't ask
    /// again" at the first launch); the Setup tab still offers it.
    pub larp_nv_profile_dont_ask: bool,
    /// A larp release the user chose to skip: no update pop-up for it again
    /// (the Setup tab still offers it).
    pub larp_skipped_tag: Option<String>,
    /// A launcher release the user chose to skip, likewise.
    pub launcher_skipped_tag: Option<String>,
    /// The runner (larp build) the last launch used, as
    /// [`crate::saves::runner_identity`] names it: a launch with another
    /// runner first backs up the saves.
    pub last_runner: Option<String>,
    /// When the saves were last backed up (unix seconds).
    pub last_backup: Option<u64>,
    /// The one-time merge of an earlier package install's own data folder into
    /// the shared save folder has been looked at.
    pub saves_merge_checked: bool,
    /// The data folder whose newer saves were merged in, when that happened.
    pub saves_merged_from: Option<String>,
    /// The backup of the shared folder made before that merge.
    pub saves_merge_backup: Option<String>,
    /// The one-time note about the merge was dismissed.
    pub saves_note_seen: bool,
    /// A frame-rate cap of 120 or 240 for larp ([`HIGH_FPS_CAPS`]). settings.ini
    /// cannot hold these, so a launch with one set passes it as
    /// `LARP_FRAME_RATE`, which wins over the file's cap (and the in-game one).
    /// `None`: the cap is the settings.ini's. Read through
    /// [`Settings::frame_rate_high`].
    #[serde(default)]
    pub larp_frame_rate_high: Option<u32>,
    /// Flags the user chose not to pass at all (`LARP_*` names), even when the
    /// launcher or its own environment would (Settings -> Flags). An array, so
    /// it comes before the tables below in settings.toml.
    pub larp_flags_off: BTreeSet<String>,
    /// `LARP_*` values the user set (Settings -> Flags); they replace any
    /// value the launcher works out or inherits.
    pub larp_flags: BTreeMap<String, String>,
    /// Per-port 120 or 240 FPS cap ([`HIGH_FPS_CAPS`]) keyed by port id
    /// (`"vodka"`, `"darner"`, `"larp-amd"`, `"minixs"`), stored separately
    /// from [`Self::larp_frame_rate_high`].
    #[serde(default)]
    pub port_frame_rate_high: BTreeMap<String, u32>,
    /// What turning on the VODKA page's "8 GB card" setting changed, to put
    /// back when it is turned off ([`crate::vodka_8gb`]). `None`: not turned
    /// on by the launcher.
    #[serde(default)]
    pub vodka_8gb_before: Option<crate::vodka_8gb::Before>,
    /// larp's start-up options.
    pub larp: LarpOptions,
}

/// The serde default for the fields that start on.
fn default_true() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            game_dir: None,
            game_exe: None,
            adapter: Adapter::default(),
            close_on_launch: true,
            larp_exe: None,
            larp_repo: None,
            larp_build: LarpBuild::default(),
            larp_home: None,
            larp_last_check: None,
            vodka_home: None,
            vodka_last_check: None,
            darner_home: None,
            darner_last_check: None,
            larp_amd_home: None,
            larp_amd_last_check: None,
            minixs_home: None,
            minixs_last_check: None,
            larp_auto_check: true,
            larp_prereleases: false,
            larp_prereleases_every_build: true,
            larp_nv_profile_dont_ask: false,
            larp_skipped_tag: None,
            launcher_skipped_tag: None,
            last_runner: None,
            last_backup: None,
            saves_merge_checked: false,
            saves_merged_from: None,
            saves_merge_backup: None,
            saves_note_seen: false,
            larp_frame_rate_high: None,
            larp_flags_off: BTreeSet::new(),
            larp_flags: BTreeMap::new(),
            port_frame_rate_high: BTreeMap::new(),
            vodka_8gb_before: None,
            larp: LarpOptions::default(),
        }
    }
}

/// The user's Documents folder: the one Windows says (a OneDrive-redirected
/// Documents included), else `%USERPROFILE%\Documents`, else the working
/// directory.
pub fn documents_dir() -> PathBuf {
    use std::os::windows::ffi::OsStringExt;

    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Documents, KF_FLAG_DEFAULT, SHGetKnownFolderPath};

    // SAFETY: `SHGetKnownFolderPath` hands back a NUL-terminated wide string
    // allocated by COM's task allocator; it is copied out once and freed
    // with `CoTaskMemFree`. On failure nothing is returned and nothing is
    // freed.
    let known = unsafe {
        SHGetKnownFolderPath(&FOLDERID_Documents, KF_FLAG_DEFAULT, None)
            .ok()
            .map(|raw| {
                let dir = std::ffi::OsString::from_wide(raw.as_wide());
                CoTaskMemFree(Some(raw.0 as *const std::ffi::c_void));
                PathBuf::from(dir)
            })
    };
    known
        .filter(|dir| !dir.as_os_str().is_empty())
        .or_else(|| {
            std::env::var_os("USERPROFILE").map(|home| PathBuf::from(home).join("Documents"))
        })
        .unwrap_or_else(|| PathBuf::from("."))
}

/// The base folder's name inside Documents.
pub const BASE_DIR_NAME: &str = "emu-launcher";

/// The base folder inside a Documents folder: `<documents>\emu-launcher`.
fn base_dir_in(documents: &Path) -> PathBuf {
    documents.join(BASE_DIR_NAME)
}

/// The launcher's base folder, `<Documents>\emu-launcher` (Documents as
/// Windows reports it, a OneDrive redirection included). Looked up once.
pub fn base_dir() -> PathBuf {
    static BASE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BASE.get_or_init(|| base_dir_in(&documents_dir())).clone()
}

/// larp's standard data folder, `%LOCALAPPDATA%\larp\data`, from the given
/// `LOCALAPPDATA`: the one folder every larp build and translation layer keeps
/// the game's saves in. `None` when there is no such variable.
pub fn shared_saves_dir_from(local_app_data: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    larp_ini::larp_data_dir_from(None, local_app_data)
}

/// [`shared_saves_dir_from`] with this machine's `LOCALAPPDATA`. (The unit
/// tests get a folder that is never created: they must not look at, or make,
/// anything of the machine's.)
pub fn shared_saves_dir() -> Option<PathBuf> {
    if cfg!(test) {
        return Some(
            std::env::temp_dir()
                .join("emu-launcher-test-shared-saves-that-is-never-created")
                .join("larp")
                .join("data"),
        );
    }
    shared_saves_dir_from(std::env::var_os("LOCALAPPDATA").as_deref())
}

/// The backups folder in a base folder: `<base>ackups`.
pub fn backups_dir_in(base: &Path) -> PathBuf {
    base.join("backups")
}

/// Where the saves backups go: `<Documents>\emu-launcherackups`. (A folder
/// that is never created in the unit tests.)
pub fn backups_dir() -> PathBuf {
    if cfg!(test) {
        return std::env::temp_dir().join("emu-launcher-test-backups-that-is-never-created");
    }
    backups_dir_in(&base_dir())
}

/// The settings file in a base folder.
fn settings_file_in(base: &Path) -> PathBuf {
    base.join("settings.toml")
}

/// The logs folder of one emulator in a base folder: `<base>\logs\<emulator>`.
fn logs_dir_in(base: &Path, emulator: &str) -> PathBuf {
    base.join("logs").join(emulator)
}

/// Where the settings live: `<Documents>\emu-launcher\settings.toml`.
pub fn path() -> PathBuf {
    settings_file_in(&base_dir())
}

/// Where an emulator's launch and update logs go:
/// `<Documents>\emu-launcher\logs\<emulator>` (`larp` for larp).
pub fn logs_dir(emulator: &str) -> PathBuf {
    logs_dir_in(&base_dir(), emulator)
}

/// The folder the earlier launcher (`larp-launcher`) used inside Documents.
fn old_base_in(documents: &Path) -> PathBuf {
    documents.join("larp-launcher")
}

/// Where the earlier larp-launcher's settings are in a Documents folder.
fn old_settings_in(documents: &Path) -> PathBuf {
    settings_file_in(&old_base_in(documents))
}

/// The file [`load`] reads: the first of `places` that is there (the base
/// folder's own, then the earlier launchers'), else none.
fn pick_settings_file(places: &[PathBuf]) -> Option<PathBuf> {
    places.iter().find(|path| path.is_file()).cloned()
}

/// Names of compatibility-port / launcher executables that must never be
/// mistaken for the game's own executable if dropped inside `game_dir`.
fn is_non_game_exe(name_lower: &str) -> bool {
    name_lower.starts_with("unins")
        || name_lower.starts_with("crash")
        || name_lower.starts_with("setup")
        || matches!(
            name_lower,
            "larp.exe"
                | "vodka.exe"
                | "vodka-launcher.exe"
                | "vodka-continued.exe"
                | "vodka-continued-launcher.exe"
                | "vodka-native.exe"
                | "hustler.exe"
                | "shadermaker.exe"
                | "packtool.exe"
                | "darner.exe"
                | "minixs.exe"
                | "jaxe.exe"
                | "victory.exe"
                | "emu-launcher.exe"
        )
}

fn is_candidate_game_exe(path: &Path) -> bool {
    if !path.is_file()
        || !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
    {
        return false;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    !is_non_game_exe(&name)
}

fn should_skip_game_scan_dir(name: &str) -> bool {
    [
        ".git",
        "cache",
        "logs",
        "backups",
        "D3D12",
        "dlss",
        "fsr",
        "streamline",
        "shader-replace",
    ]
    .iter()
    .any(|skip| name.eq_ignore_ascii_case(skip))
}

/// Parses `<Executable ... Name="..."/>` from a `MicrosoftGame.Config` file.
pub fn executable_name_from_config(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let mut offset = 0usize;
    while let Some(rel) = lower[offset..].find("<executable") {
        let tag_start = offset + rel;
        let rest = &text[tag_start..];
        let Some(tag_end) = rest.find('>') else {
            break;
        };
        let tag = &rest[..tag_end];
        let tag_lower = &lower[tag_start..tag_start + tag_end];
        if let Some(name_pos) = tag_lower.find("name=") {
            let after_eq = tag[name_pos + "name=".len()..].trim_start();
            let quote = after_eq.chars().next()?;
            if quote == '"' || quote == '\'' {
                let inner = &after_eq[quote.len_utf8()..];
                if let Some(close) = inner.find(quote) {
                    let candidate = inner[..close].trim();
                    if !candidate.is_empty() {
                        return Some(candidate.replace('/', "\\"));
                    }
                }
            }
        }
        offset = tag_start + tag_end + 1;
    }
    None
}

fn largest_game_exe_in_dir(dir: &Path) -> Option<PathBuf> {
    let mut candidates: Vec<(u64, PathBuf)> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| is_candidate_game_exe(path))
        .filter_map(|path| Some((std::fs::metadata(&path).ok()?.len(), path)))
        .collect();
    candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
    candidates.into_iter().next().map(|(_, path)| path)
}

fn collect_game_scan(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    configs: &mut Vec<PathBuf>,
    exes: &mut Vec<(u64, PathBuf)>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut subdirs = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.is_file() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.eq_ignore_ascii_case("MicrosoftGame.config") {
                configs.push(path);
            } else if is_candidate_game_exe(&path)
                && let Ok(meta) = entry.metadata()
            {
                exes.push((meta.len(), path));
            }
        } else if path.is_dir() && depth < max_depth {
            let name = entry.file_name().to_string_lossy().to_string();
            if !should_skip_game_scan_dir(&name) {
                subdirs.push(path);
            }
        }
    }
    subdirs.sort();
    for sub in subdirs {
        collect_game_scan(&sub, depth + 1, max_depth, configs, exes);
    }
}

/// Resolves the actual game root directory containing `MicrosoftGame.Config`
/// for `game_exe`, falling back to `game_exe.parent()` or `configured_game_dir`.
pub fn resolve_game_root(game_exe: &Path, configured_game_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(config) = crate::settings::larp_ini::game_config_beside(game_exe)
        && let Some(dir) = config.parent()
    {
        return Some(dir.to_path_buf());
    }
    game_exe
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(|| {
            configured_game_dir
                .filter(|dir| !dir.as_os_str().is_empty())
                .map(Path::to_path_buf)
        })
}

/// The game executable inside `dir`: the title's own name first, then
/// `Files\`, then nested `MicrosoftGame.Config` `<Executable Name="..."/>`
/// (up to depth 3), then the largest `.exe` that is neither an installer,
/// crash reporter, nor compatibility-port executable. `None` when nothing fits.
pub fn resolve_game_exe(dir: &Path) -> Option<PathBuf> {
    let own = dir.join(TITLE_EXE);
    if own.is_file() {
        return Some(own);
    }
    let files = dir.join("Files").join(TITLE_EXE);
    if files.is_file() {
        return Some(files);
    }
    let mut configs = Vec::new();
    let mut exes = Vec::new();
    collect_game_scan(dir, 0, 3, &mut configs, &mut exes);
    for config in configs {
        let Some(config_dir) = config.parent() else {
            continue;
        };
        if let Ok(text) = std::fs::read_to_string(&config)
            && let Some(exec_name) = executable_name_from_config(&text)
        {
            let candidate = config_dir.join(&exec_name);
            if is_candidate_game_exe(&candidate) {
                return Some(candidate);
            }
        }
        let title_beside = config_dir.join(TITLE_EXE);
        if title_beside.is_file() {
            return Some(title_beside);
        }
        if let Some(largest_beside) = largest_game_exe_in_dir(config_dir) {
            return Some(largest_beside);
        }
    }
    exes.sort_by_key(|a| std::cmp::Reverse(a.0));
    exes.into_iter().next().map(|(_, path)| path)
}

/// Whether `path` lies inside `dir` (or is it), comparing component by
/// component without regard to case — Windows paths do not care.
fn path_is_inside(path: &Path, dir: &Path) -> bool {
    let key = |path: &Path| -> Vec<String> {
        path.components()
            .map(|part| part.as_os_str().to_string_lossy().to_lowercase())
            .collect()
    };
    let (path, dir) = (key(path), key(dir));
    path.len() >= dir.len() && path[..dir.len()] == dir[..]
}

/// The title's own executable name.
const TITLE_EXE: &str = "game_scarlett_master.exe";

fn default_port_home(folder: &str) -> PathBuf {
    // The unit tests must never look at (or depend on) a real home folder.
    if cfg!(test) {
        return std::env::temp_dir()
            .join("emu-launcher-test-home-that-is-never-created")
            .join(folder);
    }
    base_dir().join(folder)
}

/// larp's home: `<Documents>\emu-launcher\larp`. Where larp is installed or
/// cloned unless a path is chosen.
pub fn larp_home() -> PathBuf {
    default_port_home("larp")
}

/// VODKA's home: `<Documents>\emu-launcher\vodka`. Where VODKA is installed
/// unless a path is chosen.
pub fn vodka_home() -> PathBuf {
    default_port_home("vodka")
}

/// Darner's home: `<Documents>\emu-launcher\darner`.
pub fn darner_home() -> PathBuf {
    default_port_home("darner")
}

/// `larp-amd`'s home: `<Documents>\emu-launcher\larp-amd`.
pub fn larp_amd_home() -> PathBuf {
    default_port_home("larp-amd")
}

/// MiniXS's home: `<Documents>\emu-launcher\minixs`.
pub fn minixs_home() -> PathBuf {
    default_port_home("minixs")
}

/// The `larp.exe` inside a larp home: `bin\larp.exe` (the layout of larp's
/// release package), else `target\release\larp.exe` (a source clone built in
/// place). `None` when neither is a file.
pub fn larp_exe_in_home(home: &Path) -> Option<PathBuf> {
    [
        home.join("bin").join("larp.exe"),
        home.join("target").join("release").join("larp.exe"),
    ]
    .into_iter()
    .find(|exe| exe.is_file())
}

impl Settings {
    /// The `larp.exe` a larp launch runs: the chosen file when it exists,
    /// else the one in larp's home ([`larp_home`], [`larp_exe_in_home`]).
    pub fn resolved_larp_exe(&self) -> Option<PathBuf> {
        self.resolved_larp_exe_in(&self.larp_home_dir())
    }

    /// larp's home: the chosen install folder, else [`larp_home`].
    pub fn larp_home_dir(&self) -> PathBuf {
        self.larp_home.clone().unwrap_or_else(larp_home)
    }

    /// The 120 or 240 cap to pass as `LARP_FRAME_RATE`, when one is set: a
    /// stored value that is neither (a hand-edited file) counts as none.
    pub fn frame_rate_high(&self) -> Option<u32> {
        self.larp_frame_rate_high
            .filter(|rate| HIGH_FPS_CAPS.contains(rate))
    }

    /// The 120 or 240 FPS cap configured for `port_id`, when valid.
    pub fn port_frame_rate_high(&self, port_id: &str) -> Option<u32> {
        self.port_frame_rate_high
            .get(port_id)
            .copied()
            .filter(|rate| HIGH_FPS_CAPS.contains(rate))
    }

    /// Sets or clears the per-port 120 or 240 FPS cap for `port_id`.
    pub fn set_port_frame_rate_high(&mut self, port_id: &str, cap: Option<u32>) {
        match cap.filter(|rate| HIGH_FPS_CAPS.contains(rate)) {
            Some(rate) => {
                self.port_frame_rate_high.insert(port_id.to_string(), rate);
            }
            None => {
                self.port_frame_rate_high.remove(port_id);
            }
        }
    }

    /// VODKA's home: the chosen install folder, else [`vodka_home`].
    pub fn vodka_home_dir(&self) -> PathBuf {
        self.vodka_home.clone().unwrap_or_else(vodka_home)
    }

    /// Darner's home: the chosen install folder, else [`darner_home`].
    pub fn darner_home_dir(&self) -> PathBuf {
        self.darner_home.clone().unwrap_or_else(darner_home)
    }

    /// `larp-amd`'s home: the chosen install folder, else [`larp_amd_home`].
    pub fn larp_amd_home_dir(&self) -> PathBuf {
        self.larp_amd_home.clone().unwrap_or_else(larp_amd_home)
    }

    /// MiniXS's home: the chosen install folder, else [`minixs_home`].
    pub fn minixs_home_dir(&self) -> PathBuf {
        self.minixs_home.clone().unwrap_or_else(minixs_home)
    }

    /// Install home directory for `port`.
    pub fn port_home_dir(&self, port: crate::ports::PortId) -> PathBuf {
        match port {
            crate::ports::PortId::Darner => self.darner_home_dir(),
            crate::ports::PortId::LarpAmd => self.larp_amd_home_dir(),
            crate::ports::PortId::MiniXs => self.minixs_home_dir(),
        }
    }

    /// Timestamp of the last update check (unix seconds) for `port`.
    pub fn port_last_check(&self, port: crate::ports::PortId) -> Option<u64> {
        match port {
            crate::ports::PortId::Darner => self.darner_last_check,
            crate::ports::PortId::LarpAmd => self.larp_amd_last_check,
            crate::ports::PortId::MiniXs => self.minixs_last_check,
        }
    }

    /// Records the last update check timestamp (unix seconds) for `port`.
    pub fn set_port_last_check(&mut self, port: crate::ports::PortId, at: u64) {
        match port {
            crate::ports::PortId::Darner => self.darner_last_check = Some(at),
            crate::ports::PortId::LarpAmd => self.larp_amd_last_check = Some(at),
            crate::ports::PortId::MiniXs => self.minixs_last_check = Some(at),
        }
    }

    /// The folder larp's package is installed in, the one Setup updates:
    /// where the resolved larp.exe's package is, wherever that is (an install
    /// that was moved, or a friend's), else the chosen install folder, else
    /// the default one ([`Self::larp_home_dir`]).
    pub fn larp_install_root(&self) -> PathBuf {
        self.larp_install_root_in(&self.larp_home_dir())
    }

    /// [`Self::larp_install_root`] with larp's home given.
    pub fn larp_install_root_in(&self, home: &Path) -> PathBuf {
        match self
            .resolved_larp_exe_in(home)
            .and_then(|exe| crate::larp_release::package_root(&exe))
        {
            Some(root) => root,
            None => home.to_path_buf(),
        }
    }

    /// [`Self::resolved_larp_exe`] with larp's home given.
    pub fn resolved_larp_exe_in(&self, home: &Path) -> Option<PathBuf> {
        if let Some(exe) = &self.larp_exe
            && exe.is_file()
        {
            return Some(exe.clone());
        }
        larp_exe_in_home(home)
    }

    /// larp's git clone: the chosen folder when it is a larp repository
    /// (a git repo with `.larp-root`), else the repo root above the resolved
    /// larp.exe, else larp's home when that is one
    /// ([`crate::larp_update::locate_repo`]).
    pub fn resolved_larp_repo(&self) -> Option<PathBuf> {
        self.resolved_larp_repo_in(&self.larp_home_dir())
    }

    /// [`Self::resolved_larp_repo`] with larp's home given.
    pub fn resolved_larp_repo_in(&self, home: &Path) -> Option<PathBuf> {
        crate::larp_update::locate_repo(
            self.larp_repo.as_deref(),
            self.resolved_larp_exe_in(home).as_deref(),
            home,
        )
    }

    /// The game executable a launch runs: the explicitly chosen one when it
    /// is a file, else the one found in the game folder ([`Self::auto_game_exe`]).
    pub fn resolved_game_exe(&self) -> Option<PathBuf> {
        self.game_exe
            .as_ref()
            .filter(|exe| exe.is_file())
            .cloned()
            .or_else(|| self.auto_game_exe())
    }

    /// The game executable found in the game folder ([`resolve_game_exe`]),
    /// whatever `game_exe` says.
    pub fn auto_game_exe(&self) -> Option<PathBuf> {
        self.game_dir.as_deref().and_then(resolve_game_exe)
    }

    /// Picks the game folder. The explicit exe stays only when it lies
    /// inside the new folder (compared without regard to case); an exe from
    /// elsewhere would no longer belong to the choice, so it is cleared.
    pub fn set_game_dir(&mut self, dir: PathBuf) {
        if self
            .game_exe
            .as_deref()
            .is_some_and(|exe| !path_is_inside(exe, &dir))
        {
            self.game_exe = None;
        }
        self.game_dir = Some(dir);
    }
}

/// Loads the settings from `<Documents>\emu-launcher\settings.toml` or, until
/// the first save writes it there, from what the earlier launchers left:
/// `<Documents>\larp-launcher\settings.toml`. That one stays untouched.
/// Defaults when there is no file, and defaults with the unreadable file kept
/// as `settings.toml.bak` (next to the file that was read) when it does not
/// parse — the user's edits are never destroyed.
pub fn load() -> Settings {
    let documents = documents_dir();
    load_from(&[
        settings_file_in(&base_dir_in(&documents)),
        old_settings_in(&documents),
    ])
    .0
}

/// [`load`] over explicit places, first one found wins. Also says whether
/// the file read was not the first place (so the settings should be written
/// to the base folder).
fn load_from(places: &[PathBuf]) -> (Settings, bool) {
    let Some(path) = pick_settings_file(places) else {
        return (Settings::default(), false);
    };
    let from_older = places.first() != Some(&path);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return (Settings::default(), false);
    };
    match toml::from_str(&text) {
        Ok(settings) => (settings, from_older),
        Err(err) => {
            eprintln!(
                "emu launcher: {}: not settings ({err}); keeping it as settings.toml.bak",
                path.display()
            );
            let bak = path.with_extension("toml.bak");
            let _ = std::fs::copy(&path, &bak);
            (Settings::default(), false)
        }
    }
}

/// The one-time carry-over for a settings file from before the release
/// candidate choice counted for every build: the AMD build used to get its
/// test builds whatever the choice was, so a user whose installed larp is an
/// AMD release candidate gets the choice turned on, and keeps getting them.
/// Any other install (an AMD stable release, another build, none) leaves the
/// choice as it is. Either way the carry-over is done afterwards
/// (`larp_prereleases_every_build`). Does nothing, and says `false`, when it
/// was done already; else says `true` (the settings want saving).
pub fn carry_over_prereleases(
    settings: &mut Settings,
    installed: Option<&crate::larp_release::Installed>,
) -> bool {
    use crate::larp_release::{Flavor, is_pre_release_tag};
    if settings.larp_prereleases_every_build {
        return false;
    }
    if installed.is_some_and(|i| i.build == Flavor::Amd && is_pre_release_tag(&i.tag)) {
        settings.larp_prereleases = true;
    }
    settings.larp_prereleases_every_build = true;
    true
}

/// The first-start migration: [`load`], and when the settings came from an
/// earlier launcher's file, writes them to the base folder at once (the old
/// file is left as it is); the same when the release-candidate carry-over
/// ([`carry_over_prereleases`]) changed them. Then copies the earlier
/// launcher's logs ([`migrate_logs`]), and finally organises the base folder
/// ([`prepare_base_dir`]).
pub fn load_and_migrate() -> Settings {
    let documents = documents_dir();
    let base = base_dir_in(&documents);
    let places = [settings_file_in(&base), old_settings_in(&documents)];
    let (mut settings, from_older) = load_from(&places);
    let carried = !settings.larp_prereleases_every_build && {
        let installed = crate::larp_release::read_installed(&settings.larp_install_root());
        carry_over_prereleases(&mut settings, installed.as_ref())
    };
    if (from_older || carried)
        && let Err(err) = settings.save()
    {
        eprintln!("emu launcher: writing the base folder's settings failed: {err:#}");
    }
    migrate_logs(
        &old_base_in(&documents).join("logs"),
        &logs_dir_in(&base, "larp"),
    );
    if let Err(err) = prepare_base_dir(&base) {
        eprintln!("emu launcher: preparing {} failed: {err}", base.display());
    }
    settings
}

/// Organises a base folder on the first start: creates it and its `logs`
/// folder, and writes the default `settings.toml` when there is none. An
/// existing `settings.toml` is never touched. Returns whether the default
/// file was written.
pub fn prepare_base_dir(base: &Path) -> std::io::Result<bool> {
    std::fs::create_dir_all(base.join("logs"))?;
    let file = settings_file_in(base);
    if file.exists() {
        return Ok(false);
    }
    let text = toml::to_string(&Settings::default()).map_err(std::io::Error::other)?;
    std::fs::write(&file, text)?;
    Ok(true)
}

/// Copies the earlier launcher's launch and update logs from `old` into
/// `new`, once: only when `new` does not exist yet, and never over a file
/// that is there. The old files stay. Returns how many were copied.
pub fn migrate_logs(old: &Path, new: &Path) -> usize {
    if new.exists() || !old.is_dir() {
        return 0;
    }
    if std::fs::create_dir_all(new).is_err() {
        return 0;
    }
    let mut copied = 0;
    let Ok(entries) = std::fs::read_dir(old) else {
        return 0;
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_log =
            (name.starts_with("launch-") || name.starts_with("update-")) && name.ends_with(".log");
        let target = new.join(&name);
        if is_log
            && entry.path().is_file()
            && !target.exists()
            && std::fs::copy(entry.path(), &target).is_ok()
        {
            copied += 1;
        }
    }
    copied
}

impl Settings {
    /// Writes the settings back, creating the folder if needed.
    pub fn save(&self) -> anyhow::Result<()> {
        let path = path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, toml::to_string(self)?)?;
        Ok(())
    }

    /// Cheap checks over the settings, no I/O beyond `is_file`.
    pub fn validate(&self, adapters: &[AdapterInfo]) -> Vec<Issue> {
        let mut issues = Vec::new();
        match self.resolved_game_exe() {
            None if self.game_dir.is_some() => issues.push(Issue {
                field: "game_dir",
                message: format!(
                    "No game executable found in {}.",
                    self.game_dir
                        .as_ref()
                        .map(|d| d.display().to_string())
                        .unwrap_or_default()
                ),
                severity: Severity::Block,
            }),
            None => issues.push(Issue {
                field: "game_dir",
                message: "No game folder selected.".into(),
                severity: Severity::Block,
            }),
            Some(_) => {}
        }
        if let Adapter::Luid(luid) = self.adapter
            && !adapters.iter().any(|a| a.luid == luid)
        {
            issues.push(Issue {
                field: "adapter",
                message: "The chosen GPU was not detected; the launcher picks one itself.".into(),
                severity: Severity::Warn,
            });
        }
        issues
    }
}

/// A path shortened for one line, keeping its start and its end.
pub fn truncate_middle(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let Some(keep) = max.checked_sub(1) else {
        return "…".into();
    };
    let head = keep / 2;
    let tail = keep - head;
    let chars: Vec<char> = text.chars().collect();
    format!(
        "{}…{}",
        chars[..head].iter().collect::<String>(),
        chars[chars.len() - tail..].iter().collect::<String>()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter(name: &str, luid: u64, vram: u64) -> AdapterInfo {
        AdapterInfo {
            name: name.into(),
            vendor_id: 0x1002,
            device_id: 0x7550,
            dedicated_vram_bytes: vram,
            luid,
            is_hardware: true,
            sm66: true,
            mesh_shaders: true,
            note: String::new(),
        }
    }

    fn adapters() -> Vec<AdapterInfo> {
        vec![
            adapter(
                "AMD Radeon RX 9070 XT",
                0x1002_0001,
                16 * 1024 * 1024 * 1024,
            ),
            adapter(
                "AMD Radeon(TM) Graphics",
                0x1002_0002,
                2 * 1024 * 1024 * 1024,
            ),
        ]
    }

    /// A settings file from before the pre-releases choice has it off.
    #[test]
    fn pre_releases_are_off_unless_the_file_says_so() {
        let older: Settings = toml::from_str(
            "larp_auto_check = true
",
        )
        .expect("parses");
        assert!(!older.larp_prereleases);
        assert!(!Settings::default().larp_prereleases);
        let on: Settings = toml::from_str(
            "larp_prereleases = true
",
        )
        .expect("parses");
        assert!(on.larp_prereleases);
    }

    /// The release-candidate carry-over has not been done in a file from an
    /// older launcher (the key is missing there, whatever the struct's own
    /// defaults say), and is done in new settings and in a saved file.
    #[test]
    fn an_older_settings_file_has_not_had_the_prerelease_carry_over() {
        let older: Settings = toml::from_str("larp_auto_check = true\n").expect("parses");
        assert!(!older.larp_prereleases_every_build);
        assert!(!older.larp_prereleases);
        assert!(Settings::default().larp_prereleases_every_build);
        let done: Settings =
            toml::from_str("larp_prereleases_every_build = true\n").expect("parses");
        assert!(done.larp_prereleases_every_build);
        let saved = toml::to_string(&Settings::default()).expect("serializes");
        assert!(
            saved.contains("larp_prereleases_every_build = true"),
            "{saved}"
        );
        // Through the loader too: an old file on disk, and no file at all.
        let dir = tempfile::tempdir().expect("a temp dir");
        let file = dir.path().join("settings.toml");
        std::fs::write(&file, "larp_build = \"Amd\"\nlarp_prereleases = false\n").expect("write");
        let (loaded, _) = load_from(&[file]);
        assert_eq!(loaded.larp_build, LarpBuild::Amd);
        assert!(!loaded.larp_prereleases_every_build);
        let (fresh, _) = load_from(&[dir.path().join("nope.toml")]);
        assert!(fresh.larp_prereleases_every_build);
    }

    /// The carry-over turns the release-candidate choice on for a user whose
    /// installed larp is an AMD release candidate (they were getting test
    /// builds), and leaves it alone otherwise; it is done once.
    #[test]
    fn the_carry_over_turns_the_choice_on_for_an_amd_release_candidate_only() {
        use crate::larp_release::{Flavor, Installed};
        let installed = |tag: &str, build: Flavor| Installed {
            tag: tag.into(),
            build,
            asset: String::new(),
            sha256: String::new(),
            installed_at: 0,
        };
        let older = |prereleases: bool| Settings {
            larp_prereleases: prereleases,
            larp_prereleases_every_build: false,
            ..Settings::default()
        };
        // An AMD release candidate: the choice goes on, the carry-over is done.
        for tag in ["v1.3.1-amd-rc.3", "v1.3.1-amd-rc.4", "v1.2.6-rc.1"] {
            let mut settings = older(false);
            assert!(carry_over_prereleases(
                &mut settings,
                Some(&installed(tag, Flavor::Amd))
            ));
            assert!(settings.larp_prereleases, "{tag}");
            assert!(settings.larp_prereleases_every_build, "{tag}");
        }
        // An AMD stable release: the choice stays off.
        for tag in ["v1.3.0", "v1.3.0-amd", "v1.2.4-amd"] {
            let mut settings = older(false);
            assert!(carry_over_prereleases(
                &mut settings,
                Some(&installed(tag, Flavor::Amd))
            ));
            assert!(!settings.larp_prereleases, "{tag}");
            assert!(settings.larp_prereleases_every_build, "{tag}");
        }
        // Another build's release candidate, or an install of nothing known:
        // the choice stays as it was.
        for build in [Flavor::Standard, Flavor::Arc] {
            let mut settings = older(false);
            assert!(carry_over_prereleases(
                &mut settings,
                Some(&installed("v1.3.1-rc.4", build))
            ));
            assert!(!settings.larp_prereleases, "{build:?}");
            assert!(settings.larp_prereleases_every_build);
        }
        let mut settings = older(false);
        assert!(carry_over_prereleases(&mut settings, None));
        assert!(!settings.larp_prereleases);
        assert!(settings.larp_prereleases_every_build);
        // A choice that was on stays on.
        let mut settings = older(true);
        assert!(carry_over_prereleases(
            &mut settings,
            Some(&installed("v1.3.0", Flavor::Amd))
        ));
        assert!(settings.larp_prereleases);
        // Done already: nothing changes, nothing to save.
        let mut settings = Settings {
            larp_prereleases: false,
            larp_prereleases_every_build: true,
            ..Settings::default()
        };
        let before = settings.clone();
        assert!(!carry_over_prereleases(
            &mut settings,
            Some(&installed("v1.3.1-amd-rc.3", Flavor::Amd))
        ));
        assert_eq!(settings, before);
    }

    /// The build choice has the Intel Arc build, and automatic follows the
    /// card's make.
    #[test]
    fn the_build_choice_follows_the_card_and_has_the_intel_arc_build() {
        use crate::larp_release::Flavor;
        assert_eq!(
            LarpBuild::ALL,
            [
                LarpBuild::Auto,
                LarpBuild::Amd,
                LarpBuild::Arc,
                LarpBuild::Standard
            ]
        );
        assert_eq!(LarpBuild::Arc.label(), "Intel Arc");
        assert_eq!(LarpBuild::Standard.label(), "Standard (NVIDIA and others)");
        for (vendor, flavor) in [
            (Some(GpuVendor::Amd), Flavor::Amd),
            (Some(GpuVendor::Intel), Flavor::Arc),
            (Some(GpuVendor::Nvidia), Flavor::Standard),
            (Some(GpuVendor::Other), Flavor::Standard),
            (None, Flavor::Standard),
        ] {
            assert_eq!(LarpBuild::Auto.resolve(vendor), flavor, "{vendor:?}");
        }
        // A chosen build is that build on any card.
        for vendor in [None, Some(GpuVendor::Amd), Some(GpuVendor::Intel)] {
            assert_eq!(LarpBuild::Amd.resolve(vendor), Flavor::Amd);
            assert_eq!(LarpBuild::Arc.resolve(vendor), Flavor::Arc);
            assert_eq!(LarpBuild::Standard.resolve(vendor), Flavor::Standard);
        }
        // A saved choice names the build as before.
        let arc: Settings = toml::from_str("larp_build = \"Arc\"\n").expect("parses");
        assert_eq!(arc.larp_build, LarpBuild::Arc);
    }

    /// The settings round-trip through TOML, the persistence format.
    #[test]
    fn the_settings_round_trip_through_toml() {
        let settings = Settings {
            game_dir: Some(PathBuf::from(r"D:\Games\Example")),
            game_exe: Some(PathBuf::from(r"C:\Games\game.exe")),
            adapter: Adapter::Luid(0x1002_0002),
            close_on_launch: false,
            larp_exe: Some(PathBuf::from(r"D:\tools\larp\larp.exe")),
            larp_repo: Some(PathBuf::from(r"D:\src\larp")),
            larp_build: LarpBuild::Amd,
            larp_home: Some(PathBuf::from(r"D:\Tools\larp")),
            larp_last_check: Some(1_800_000_000),
            vodka_home: Some(PathBuf::from(r"D:\Tools\vodka")),
            vodka_last_check: Some(1_800_000_050),
            darner_home: Some(PathBuf::from(r"D:\Tools\darner")),
            darner_last_check: Some(1_800_000_060),
            larp_amd_home: Some(PathBuf::from(r"D:\Tools\larp-amd")),
            larp_amd_last_check: Some(1_800_000_070),
            minixs_home: Some(PathBuf::from(r"D:\Tools\minixs")),
            minixs_last_check: Some(1_800_000_080),
            larp_auto_check: false,
            larp_prereleases: true,
            larp_prereleases_every_build: true,
            larp_nv_profile_dont_ask: true,
            larp_skipped_tag: Some("v1.1.3-amd".to_string()),
            launcher_skipped_tag: Some("v0.2.0".to_string()),
            last_runner: Some("larp v1.1.2-amd AMD package".to_string()),
            last_backup: Some(1_800_000_100),
            saves_merge_checked: true,
            saves_merged_from: Some(r"D:\Tools\larp\data".to_string()),
            saves_merge_backup: Some(r"D:\Backups\saves-x.zip".to_string()),
            saves_note_seen: true,
            larp_frame_rate_high: Some(120),
            larp_flags_off: ["LARP_HOST_MAX_WAVE".to_string()].into(),
            larp_flags: [
                ("LARP_PIPELINE_WAIT_MS".to_string(), "8".to_string()),
                ("LARP_CONTROLS".to_string(), "mnk".to_string()),
            ]
            .into(),
            port_frame_rate_high: [("darner".to_string(), 120), ("vodka".to_string(), 240)].into(),
            vodka_8gb_before: Some(crate::vodka_8gb::Before {
                profile: LarpProfile::SeriesX,
                frame_generation: Some("2x".to_string()),
                neural_rendering: None,
            }),
            larp: LarpOptions {
                quiet_logs: true,
                ..Default::default()
            },
        };
        let text = toml::to_string(&settings).expect("serializes");
        let back: Settings = toml::from_str(&text).expect("parses");
        assert_eq!(back, settings);
        // The flags are written with the other keys, before the tables, and
        // the [larp] table still follows them.
        assert!(
            text.contains("larp_flags_off = [\"LARP_HOST_MAX_WAVE\"]"),
            "{text}"
        );
        assert!(text.contains("[larp_flags]"), "{text}");
        assert!(text.contains("LARP_PIPELINE_WAIT_MS = \"8\""), "{text}");
        assert!(text.contains("[larp]"), "{text}");
        assert!(
            text.find("larp_auto_check").expect("a key")
                < text.find("[larp_flags]").expect("a table"),
            "{text}"
        );
        // A file from before the flags existed loads with none.
        let old = r#"game_dir = 'D:\Games\Example'
larp_auto_check = true

[larp]
quiet_logs = true
"#;
        let old: Settings = toml::from_str(old).expect("an old file loads");
        assert!(old.larp_flags.is_empty() && old.larp_flags_off.is_empty());
        assert!(old.larp.quiet_logs);
        // A file from an earlier launcher (no fields) loads with defaults,
        // except that its release-candidate carry-over has not been done.
        let empty: Settings = toml::from_str("").expect("parses");
        assert_eq!(
            empty,
            Settings {
                larp_prereleases_every_build: false,
                ..Settings::default()
            }
        );
        assert!(empty.close_on_launch && empty.larp_auto_check);
    }

    /// The settings file of the earlier larp-launcher, as it was on disk
    /// (with keys that no longer exist): it loads, the
    /// removed keys are ignored, and every value larp needs is kept.
    #[test]
    fn the_current_larp_launcher_settings_file_loads() {
        let text = r#"game_dir = 'D:\Games\Example'
console = "SeriesX"
ray_tracing = false
safe_mode = false
build = "Diag"
resolution = "Auto"
upscaler = "TitleOwn"
frame_cap = "Native30"
dred = "Faults"
map_threads = 8
fullscreen = true
caption_meter = true
adapter = "Auto"
extra_env = []
launch_target = "Larp"
window_mode = "Borderless"
community_res = "R4k"
fsr_level = "Performance"
frame_gen = false
clean_mode = true
preload = false
close_on_launch = true
larp_last_check = 1796502981
larp_auto_check = true

[larp]
display = "Borderless"
fps_cap = "GameDefault"
upscaler = "GameDefault"
upscaler_quality = "GameDefault"
frame_generation = "GameDefault"
reflex = "GameDefault"
profile = "SeriesX"
textures = "Quality"
quiet_logs = false
"#;
        let settings: Settings = toml::from_str(text).expect("the file still parses");
        assert_eq!(settings.game_dir, Some(PathBuf::from(r"D:\Games\Example")));
        assert!(settings.close_on_launch);
        assert_eq!(settings.larp_last_check, Some(1_796_502_981));
        assert!(settings.larp_auto_check);
        assert_eq!(settings.adapter, Adapter::Auto);
        assert_eq!(settings.larp, LarpOptions::default());
        // Other emulators' or older launchers' leftovers: still fine.
        let odd: Settings =
            toml::from_str("launch_target = 'Community'\ncommunity_res = 'R4k'\nfsr_level = 'X'\n")
                .expect("unknown keys are ignored");
        assert_eq!(
            odd,
            Settings {
                larp_prereleases_every_build: false,
                ..Settings::default()
            }
        );
    }

    /// The base folder is `emu-launcher` inside Documents; the settings and
    /// the per-emulator logs sit in it.
    #[test]
    fn the_base_folder_holds_the_settings_and_the_logs_per_emulator() {
        let documents = Path::new(r"D:\Redirected\Documents");
        let base = base_dir_in(documents);
        assert_eq!(base, PathBuf::from(r"D:\Redirected\Documents\emu-launcher"));
        assert_eq!(
            settings_file_in(&base),
            PathBuf::from(r"D:\Redirected\Documents\emu-launcher\settings.toml")
        );
        assert_eq!(
            logs_dir_in(&base, "larp"),
            PathBuf::from(r"D:\Redirected\Documents\emu-launcher\logs\larp")
        );
        assert_eq!(
            logs_dir_in(&base, "other"),
            PathBuf::from(r"D:\Redirected\Documents\emu-launcher\logs\other")
        );
        // The earlier launcher's places.
        assert_eq!(
            old_settings_in(documents),
            PathBuf::from(r"D:\Redirected\Documents\larp-launcher\settings.toml")
        );
        // The real thing follows Documents as Windows reports it (nothing
        // is written here).
        let documents = documents_dir();
        assert!(documents.is_absolute(), "{}", documents.display());
        assert_eq!(base_dir(), documents.join("emu-launcher"));
        assert_eq!(path(), documents.join("emu-launcher").join("settings.toml"));
        assert_eq!(
            logs_dir("larp"),
            documents.join("emu-launcher").join("logs").join("larp")
        );
    }

    /// The first start makes the base folder and its logs folder and writes
    /// the default settings; a settings file that is there is left byte for
    /// byte.
    #[test]
    fn the_first_start_organises_the_base_folder_and_never_overwrites() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let base = dir.path().join("Documents").join("emu-launcher");
        // Nothing there: the folders and the default file appear.
        assert!(prepare_base_dir(&base).expect("prepared"));
        assert!(base.join("logs").is_dir());
        let file = base.join("settings.toml");
        let written = std::fs::read_to_string(&file).expect("the default file");
        let loaded: Settings = toml::from_str(&written).expect("it parses");
        assert_eq!(loaded, Settings::default());
        // A second start leaves it as it is.
        assert!(!prepare_base_dir(&base).expect("prepared"));
        assert_eq!(std::fs::read_to_string(&file).expect("read"), written);
        // The user's own file is kept byte for byte, odd formatting and all.
        let mine = "game_dir =   'D:\\Games\\Example'   # mine\nclose_on_launch = false\n";
        std::fs::write(&file, mine).expect("the user's file");
        assert!(!prepare_base_dir(&base).expect("prepared"));
        assert_eq!(std::fs::read(&file).expect("read"), mine.as_bytes());
        // A base folder that is there without a logs folder gets one.
        let half = dir.path().join("half");
        std::fs::create_dir_all(&half).expect("a bare base");
        assert!(prepare_base_dir(&half).expect("prepared"));
        assert!(half.join("logs").is_dir() && half.join("settings.toml").is_file());
        // The base folder's logs\<emulator> folders are made later, by the
        // launches; nothing of larp's is created here.
        assert!(!base.join("larp").exists() && !base.join("logs").join("larp").exists());
    }

    /// The file to read is the first place that has one: the base folder's,
    /// then the earlier launchers'; with none there is nothing to read.
    #[test]
    fn the_settings_file_falls_back_through_the_older_launchers_places() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let new = dir.path().join("emu").join("settings.toml");
        let old = dir.path().join("larp-launcher").join("settings.toml");
        let older = dir.path().join("local").join("settings.toml");
        let places = [new.clone(), old.clone(), older.clone()];
        assert_eq!(pick_settings_file(&places), None, "none is there");
        std::fs::create_dir_all(older.parent().expect("a parent")).expect("folder");
        std::fs::write(&older, "").expect("the oldest file");
        assert_eq!(pick_settings_file(&places), Some(older.clone()));
        std::fs::create_dir_all(old.parent().expect("a parent")).expect("folder");
        std::fs::write(&old, "").expect("the earlier file");
        assert_eq!(pick_settings_file(&places), Some(old.clone()));
        // A folder where the new file would be is not a file to read.
        std::fs::create_dir_all(&new).expect("a folder named like the file");
        assert_eq!(pick_settings_file(&places), Some(old));
        std::fs::remove_dir(&new).expect("removed");
        std::fs::create_dir_all(new.parent().expect("a parent")).expect("folder");
        std::fs::write(&new, "").expect("the new file");
        assert_eq!(pick_settings_file(&places), Some(new));
    }

    /// The user's choices carry over from the earlier launcher's file, which
    /// is read and left exactly as it was; once the base folder's file exists
    /// it wins.
    #[test]
    fn load_reads_the_old_file_and_leaves_it_alone() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let new = dir.path().join("emu").join("settings.toml");
        let old = dir.path().join("larp-launcher").join("settings.toml");
        let places = [new.clone(), old.clone()];
        std::fs::create_dir_all(old.parent().expect("a parent")).expect("old folder");
        let text = r"game_dir = 'D:\Games\Example'
launch_target = 'Larp'
close_on_launch = false
larp_auto_check = false
";
        std::fs::write(&old, text).expect("the old file");
        let (loaded, from_older) = load_from(&places);
        assert!(from_older, "the caller writes it to the base folder");
        assert_eq!(loaded.game_dir, Some(PathBuf::from(r"D:\Games\Example")));
        assert!(!loaded.close_on_launch && !loaded.larp_auto_check);
        assert_eq!(std::fs::read_to_string(&old).expect("old"), text);
        assert!(!new.exists(), "loading writes nothing");
        // The new file, once there, is the one read.
        std::fs::create_dir_all(new.parent().expect("a parent")).expect("new folder");
        std::fs::write(&new, "close_on_launch = true\n").expect("the new file");
        let (loaded, from_older) = load_from(&places);
        assert!(!from_older);
        assert!(loaded.close_on_launch);
        assert_eq!(loaded.game_dir, None, "the old file is no longer read");
        assert_eq!(std::fs::read_to_string(&old).expect("old"), text);
        // Nothing anywhere: defaults, nothing to write.
        let (none, from_older) = load_from(&[dir.path().join("nope.toml")]);
        assert_eq!(none, Settings::default());
        assert!(!from_older);
    }

    /// A file that does not parse is kept as `.toml.bak` beside the file
    /// that was read, and defaults load.
    #[test]
    fn an_unparsable_file_is_kept_beside_the_file_that_was_read() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let new = dir.path().join("emu").join("settings.toml");
        let old = dir.path().join("larp-launcher").join("settings.toml");
        let places = [new.clone(), old.clone()];
        std::fs::create_dir_all(old.parent().expect("a parent")).expect("old folder");
        std::fs::write(&old, "this is = not [settings\n").expect("a bad old file");
        assert_eq!(load_from(&places).0, Settings::default());
        assert!(old.with_extension("toml.bak").is_file());
        assert!(!new.with_extension("toml.bak").exists());
        std::fs::create_dir_all(new.parent().expect("a parent")).expect("new folder");
        std::fs::write(&new, "close_on_launch = 'maybe'\n").expect("a bad new file");
        assert_eq!(load_from(&places).0, Settings::default());
        assert!(new.with_extension("toml.bak").is_file());
    }

    /// The earlier launcher's launch and update logs are copied into the
    /// emulator's logs folder once; the old ones stay, nothing is
    /// overwritten, and a second start copies nothing.
    #[test]
    fn the_old_logs_are_copied_once_and_left_in_place() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let old = dir.path().join("larp-launcher").join("logs");
        let new = dir.path().join("emu-launcher").join("logs").join("larp");
        std::fs::create_dir_all(&old).expect("old logs");
        for name in [
            "launch-20261205-132856.log",
            "launch-20261205-133504.log",
            "update-20261205-150000.log",
            "notes.txt",
        ] {
            std::fs::write(old.join(name), name).expect("a file");
        }
        // Nothing to copy from a folder that is not there.
        assert_eq!(migrate_logs(&dir.path().join("missing"), &new), 0);
        assert!(!new.exists());
        assert_eq!(migrate_logs(&old, &new), 3);
        let mut copied: Vec<String> = std::fs::read_dir(&new)
            .expect("new logs")
            .map(|e| {
                e.expect("an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        copied.sort();
        assert_eq!(
            copied,
            [
                "launch-20261205-132856.log",
                "launch-20261205-133504.log",
                "update-20261205-150000.log"
            ]
        );
        assert_eq!(
            std::fs::read_to_string(new.join("launch-20261205-132856.log")).expect("copy"),
            "launch-20261205-132856.log"
        );
        // The old ones are all still there.
        assert_eq!(std::fs::read_dir(&old).expect("old").count(), 4);
        // A second start: the folder exists, so nothing is copied, and a log
        // made since is not touched.
        std::fs::write(new.join("launch-20261205-132856.log"), "newer").expect("edit");
        std::fs::write(old.join("launch-20261206-000000.log"), "later").expect("a later log");
        assert_eq!(migrate_logs(&old, &new), 0);
        assert!(!new.join("launch-20261206-000000.log").exists());
        assert_eq!(
            std::fs::read_to_string(new.join("launch-20261205-132856.log")).expect("kept"),
            "newer"
        );
    }

    #[test]
    fn validation_blocks_a_bad_game_and_warns_about_a_missing_gpu() {
        let adapters = adapters();
        let settings = Settings {
            game_exe: Some(PathBuf::from(r"C:\missing\game.exe")),
            adapter: Adapter::Luid(0xdead_beef),
            ..Default::default()
        };
        let issues = settings.validate(&adapters);
        assert_eq!(
            issues
                .iter()
                .filter(|i| i.severity == Severity::Block)
                .count(),
            1
        );
        assert_eq!(
            issues
                .iter()
                .filter(|i| i.severity == Severity::Warn)
                .count(),
            1
        );
        assert!(
            issues
                .iter()
                .all(|i| i.field != "game_exe" || i.severity == Severity::Block)
        );
    }

    #[test]
    fn a_good_game_and_selection_raise_nothing() {
        let settings = Settings {
            // A file that exists and is an .exe: this very test binary.
            game_exe: std::env::current_exe().ok(),
            adapter: Adapter::Luid(0x1002_0001),
            ..Default::default()
        };
        assert!(settings.validate(&adapters()).is_empty());
    }

    /// larp.exe: a chosen file that exists wins; one that does not (or a
    /// folder) is ignored; then `bin\larp.exe` of larp's home (the release
    /// package), then `target\release\larp.exe` (a clone built in place);
    /// else none. Always a temp home, never a real folder.
    #[test]
    fn resolved_larp_exe_follows_the_choice_then_the_homes_bin_then_its_build() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("home");
        let touch = |path: &Path| {
            std::fs::create_dir_all(path.parent().expect("a dir")).expect("dirs");
            std::fs::write(path, b"MZ").expect("a file");
        };
        let chosen = dir.path().join("mine").join("larp.exe");
        let bin = home.join("bin").join("larp.exe");
        let built = home.join("target").join("release").join("larp.exe");
        let mut settings = Settings::default();
        // Nothing anywhere: none.
        assert_eq!(settings.resolved_larp_exe_in(&home), None);
        assert_eq!(larp_exe_in_home(&home), None);
        // A clone built in place.
        touch(&built);
        assert_eq!(settings.resolved_larp_exe_in(&home), Some(built.clone()));
        // The release package's bin\ wins over the build.
        touch(&bin);
        assert_eq!(settings.resolved_larp_exe_in(&home), Some(bin.clone()));
        assert_eq!(larp_exe_in_home(&home), Some(bin.clone()));
        // A chosen file that exists wins over both.
        touch(&chosen);
        settings.larp_exe = Some(chosen.clone());
        assert_eq!(settings.resolved_larp_exe_in(&home), Some(chosen));
        // A chosen file that is missing, or a folder, falls through.
        settings.larp_exe = Some(dir.path().join("missing").join("larp.exe"));
        assert_eq!(settings.resolved_larp_exe_in(&home), Some(bin.clone()));
        settings.larp_exe = Some(dir.path().to_path_buf());
        assert_eq!(settings.resolved_larp_exe_in(&home), Some(bin.clone()));
        // Without the package's exe, the build is used.
        std::fs::remove_file(&bin).expect("removed");
        assert_eq!(settings.resolved_larp_exe_in(&home), Some(built.clone()));
        std::fs::remove_file(&built).expect("removed");
        assert_eq!(settings.resolved_larp_exe_in(&home), None);
        // The real home is `<Documents>\emu-launcher\larp` (tests get a temp
        // path that is never created).
        assert!(larp_home().ends_with("larp"));
        assert_eq!(Settings::default().resolved_larp_exe(), None);
    }

    /// larp's real home is a folder named `larp` in the base folder.
    #[test]
    fn larp_home_is_the_larp_folder_of_the_base_folder() {
        // Outside the tests it is `base_dir().join("larp")`.
        assert_eq!(
            base_dir_in(Path::new(r"D:\Docs")).join("larp"),
            PathBuf::from(r"D:\Docs\emu-launcher\larp")
        );
    }

    /// The game executable discovery: the title's own name, then
    /// `Files\`, then the largest non-runtime `.exe`.
    #[test]
    fn resolve_game_exe_finds_the_title() {
        let dir = tempfile::tempdir().expect("a temp dir");
        assert_eq!(
            resolve_game_exe(dir.path()),
            None,
            "an empty folder finds nothing"
        );
        let own = dir.path().join(TITLE_EXE);
        std::fs::write(&own, b"MZ").expect("the title");
        assert_eq!(resolve_game_exe(dir.path()), Some(own.clone()));
        // A `Files\` copy is found when the top level has none.
        std::fs::remove_file(&own).expect("removed");
        let files = dir.path().join("Files").join(TITLE_EXE);
        std::fs::create_dir_all(files.parent().expect("a files parent")).expect("Files");
        std::fs::write(&files, b"MZ").expect("the title in Files");
        assert_eq!(resolve_game_exe(dir.path()), Some(files.clone()));
        // Installers and crash reporters never win the scan.
        std::fs::remove_file(&files).expect("removed");
        for name in ["unins000.exe", "crash-report.exe"] {
            std::fs::write(dir.path().join(name), b"MZ").expect(name);
        }
        assert_eq!(
            resolve_game_exe(dir.path()),
            None,
            "only installer and crash exes"
        );
        let game = dir.path().join("BigGame.exe");
        std::fs::write(&game, b"MZ").expect("a game");
        std::fs::write(dir.path().join("SmallGame.exe"), b"M").expect("a smaller game");
        assert_eq!(resolve_game_exe(dir.path()), Some(game), "the largest wins");
    }

    #[test]
    fn resolve_game_exe_discovers_nested_config_and_skips_runner_exes() {
        let dir = tempfile::tempdir().expect("temp dir");
        for runner in [
            "darner.exe",
            "vodka.exe",
            "vodka-continued.exe",
            "vodka-continued-launcher.exe",
            "vodka-native.exe",
            "hustler.exe",
            "MiniXS.exe",
            "larp.exe",
            "setup.exe",
        ] {
            std::fs::write(dir.path().join(runner), vec![b'M'; 4096]).expect(runner);
        }
        assert_eq!(
            resolve_game_exe(dir.path()),
            None,
            "runner and setup executables in game_dir must never be picked as the game"
        );

        let content = dir.path().join("Content");
        std::fs::create_dir_all(&content).expect("Content dir");
        std::fs::write(
            content.join("MicrosoftGame.Config"),
            r#"<Game><TitleId>7952987A</TitleId><ExecutableList><Executable Name="CustomTitle.exe" /></ExecutableList></Game>"#,
        )
        .expect("config");
        let custom_exe = content.join("CustomTitle.exe");
        std::fs::write(&custom_exe, b"MZ").expect("custom title exe");
        assert_eq!(resolve_game_exe(dir.path()), Some(custom_exe));
    }

    #[test]
    fn port_frame_rate_high_filters_and_round_trips() {
        let mut settings = Settings::default();
        assert_eq!(settings.port_frame_rate_high("darner"), None);
        settings.set_port_frame_rate_high("darner", Some(120));
        assert_eq!(settings.port_frame_rate_high("darner"), Some(120));
        settings.set_port_frame_rate_high("darner", Some(90));
        assert_eq!(settings.port_frame_rate_high("darner"), None);
        settings.port_frame_rate_high.insert("vodka".into(), 999);
        assert_eq!(settings.port_frame_rate_high("vodka"), None);
        settings.set_port_frame_rate_high("vodka", Some(240));
        assert_eq!(settings.port_frame_rate_high("vodka"), Some(240));
        settings.set_port_frame_rate_high("vodka", None);
        assert_eq!(settings.port_frame_rate_high("vodka"), None);
    }

    /// An explicit `game_exe` that is a file wins over the exe found in
    /// the game folder; with none (or a missing file) the folder's exe is
    /// the game, and with neither there is no game.
    #[test]
    fn an_explicit_exe_wins_over_the_game_folder() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let folder = dir.path().join("folder");
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir_all(&folder).expect("the folder");
        std::fs::create_dir_all(&elsewhere).expect("the other folder");
        let in_folder = folder.join(TITLE_EXE);
        std::fs::write(&in_folder, b"MZ").expect("the title in the folder");
        let picked = elsewhere.join("picked.exe");
        std::fs::write(&picked, b"MZ").expect("the picked exe");

        // No folder: the picked exe is the game.
        let mut settings = Settings {
            game_dir: None,
            game_exe: Some(picked.clone()),
            ..Default::default()
        };
        assert_eq!(settings.resolved_game_exe(), Some(picked.clone()));
        // Both set: the explicit exe wins, the folder's is only the auto one.
        settings.game_dir = Some(folder.clone());
        assert_eq!(settings.resolved_game_exe(), Some(picked.clone()));
        assert_eq!(settings.auto_game_exe(), Some(in_folder.clone()));
        // The exe cleared ("Auto"): the folder's exe is the game.
        settings.game_exe = None;
        assert_eq!(settings.resolved_game_exe(), Some(in_folder.clone()));
        // An explicit exe that is gone is not a game: back to the folder's.
        settings.game_exe = Some(elsewhere.join("gone.exe"));
        assert_eq!(settings.resolved_game_exe(), Some(in_folder));
        // Neither: nothing.
        settings.game_dir = None;
        assert_eq!(settings.resolved_game_exe(), None);
        assert_eq!(settings.auto_game_exe(), None);
    }

    /// Picking a game folder keeps the explicit exe only when it lies
    /// inside the new folder (case does not matter); any other exe goes.
    #[test]
    fn a_folder_pick_keeps_only_an_exe_inside_it() {
        let mut settings = Settings {
            game_exe: Some(PathBuf::from(r"D:\Games\Title\Files\title.exe")),
            ..Default::default()
        };
        settings.set_game_dir(PathBuf::from(r"D:\Games\Title"));
        assert_eq!(settings.game_dir, Some(PathBuf::from(r"D:\Games\Title")));
        assert_eq!(
            settings.game_exe,
            Some(PathBuf::from(r"D:\Games\Title\Files\title.exe")),
            "inside the new folder: kept"
        );
        settings.set_game_dir(PathBuf::from(r"d:\games\TITLE\"));
        assert!(
            settings.game_exe.is_some(),
            "case and a trailing slash do not matter"
        );
        settings.set_game_dir(PathBuf::from(r"D:\Games\Title\Files"));
        assert!(settings.game_exe.is_some(), "the exe's own folder: kept");
        settings.set_game_dir(PathBuf::from(r"D:\Games\Other"));
        assert_eq!(settings.game_dir, Some(PathBuf::from(r"D:\Games\Other")));
        assert_eq!(settings.game_exe, None, "from elsewhere: cleared");
        // A folder that only starts with the same letters is not the parent.
        settings.game_exe = Some(PathBuf::from(r"D:\Games\Title2\title.exe"));
        settings.set_game_dir(PathBuf::from(r"D:\Games\Title"));
        assert_eq!(settings.game_exe, None);
        // No exe, nothing to clear.
        settings.set_game_dir(PathBuf::from(r"D:\Games\Third"));
        assert_eq!(settings.game_dir, Some(PathBuf::from(r"D:\Games\Third")));
    }

    /// The larp update settings default to automatic (no chosen clone, never
    /// checked, checking on) and survive TOML; an older file loads with them.
    #[test]
    fn the_larp_update_settings_default_and_round_trip() {
        let old: Settings = toml::from_str(
            "launch_target = 'Larp'
",
        )
        .expect("parses");
        assert_eq!(old.larp_repo, None);
        assert_eq!(old.larp_last_check, None);
        assert!(old.larp_auto_check);
        let defaults = Settings::default();
        assert_eq!(
            (
                defaults.larp_repo.clone(),
                defaults.larp_last_check,
                defaults.larp_auto_check
            ),
            (None, None, true)
        );
        let settings = Settings {
            larp_repo: Some(PathBuf::from(r"D:\src\larp")),
            larp_last_check: Some(1_800_000_000),
            larp_auto_check: false,
            ..Default::default()
        };
        let text = toml::to_string(&settings).expect("serializes");
        let back: Settings = toml::from_str(&text).expect("parses");
        assert_eq!(back, settings);
    }

    /// The VODKA settings are optional: a settings.toml from before them (or
    /// without them) loads with none, they survive TOML, and the home is the
    /// chosen folder, else `vodka` beside larp's (a temp folder in the tests,
    /// never a real one).
    #[test]
    fn the_vodka_settings_default_to_none_and_round_trip() {
        let old: Settings = toml::from_str(
            "larp_last_check = 1796502981\nlarp_auto_check = false\n\n[larp]\nquiet_logs = true\n",
        )
        .expect("parses");
        assert_eq!(old.vodka_home, None);
        assert_eq!(old.vodka_last_check, None);
        assert_eq!(old.larp_last_check, Some(1_796_502_981));
        assert!(old.larp.quiet_logs);
        let empty: Settings = toml::from_str("").expect("parses");
        assert_eq!((empty.vodka_home, empty.vodka_last_check), (None, None));
        let defaults = Settings::default();
        assert_eq!(
            (defaults.vodka_home, defaults.vodka_last_check),
            (None, None)
        );
        // Unset keys are not written.
        let text = toml::to_string(&Settings::default()).expect("serializes");
        assert!(!text.contains("vodka"), "{text}");
        let settings = Settings {
            vodka_home: Some(PathBuf::from(r"D:\Tools\vodka")),
            vodka_last_check: Some(1_800_000_000),
            ..Default::default()
        };
        let text = toml::to_string(&settings).expect("serializes");
        let back: Settings = toml::from_str(&text).expect("parses");
        assert_eq!(back, settings);
        assert_eq!(back.vodka_home_dir(), PathBuf::from(r"D:\Tools\vodka"));
        assert_eq!(Settings::default().vodka_home_dir(), vodka_home());
        assert_eq!(
            vodka_home().file_name(),
            Some(std::ffi::OsStr::new("vodka"))
        );
        assert_eq!(
            vodka_home().parent(),
            larp_home().parent(),
            "beside larp's home"
        );
        assert!(!vodka_home().exists(), "the test home is never made");
    }

    /// larp has two display modes, windowed and borderless: the row offers just
    /// those, and the "Fullscreen" an earlier launcher stored (there is no
    /// exclusive fullscreen) still loads, and is shown and passed as borderless.
    #[test]
    fn the_display_row_has_two_modes_and_an_old_fullscreen_is_borderless() {
        assert_eq!(
            LarpDisplay::ALL,
            [LarpDisplay::Borderless, LarpDisplay::Windowed]
        );
        let labels: Vec<&str> = LarpDisplay::ALL.iter().map(|d| d.label()).collect();
        assert_eq!(labels, ["Borderless fullscreen", "Windowed"]);
        let env = |display: &str| -> Vec<(String, String)> {
            toml::from_str::<Settings>(&format!(
                "[larp]\ndisplay = '{display}'\nquiet_logs = true\n"
            ))
            .expect("an old settings file loads")
            .larp
            .to_env()
        };
        let pair = |k: &str, v: &str| (k.to_string(), v.to_string());
        // The old file's value loads as it was stored, and means borderless.
        let old: Settings =
            toml::from_str("[larp]\ndisplay = 'Fullscreen'\n").expect("an old settings file loads");
        assert_eq!(old.larp.display, LarpDisplay::Fullscreen);
        assert_eq!(old.larp.display.normalized(), LarpDisplay::Borderless);
        assert_eq!(old.larp.display.label(), "Borderless fullscreen");
        assert_eq!(
            env("Fullscreen"),
            [
                pair("LARP_DISPLAY_MODE", "borderless"),
                pair("LARP_LOG", "warn")
            ]
        );
        assert_eq!(
            env("Borderless"),
            [
                pair("LARP_DISPLAY_MODE", "borderless"),
                pair("LARP_LOG", "warn")
            ]
        );
        assert_eq!(
            env("Windowed"),
            [
                pair("LARP_DISPLAY_MODE", "windowed"),
                pair("LARP_LOG", "warn")
            ]
        );
        // Nothing passes "fullscreen" any more.
        for display in [
            LarpDisplay::Borderless,
            LarpDisplay::Fullscreen,
            LarpDisplay::Windowed,
        ] {
            assert!(matches!(display.env_value(), "borderless" | "windowed"));
        }
    }

    /// The 120/240 frame rate cap is optional in settings.toml (a file from
    /// before it loads with none), survives TOML, and only 120 and 240 count.
    #[test]
    fn the_high_frame_rate_cap_is_optional_in_settings_toml() {
        let old: Settings =
            toml::from_str("larp_last_check = 1796502981\n\n[larp]\nquiet_logs = true\n")
                .expect("parses");
        assert_eq!(old.larp_frame_rate_high, None);
        assert_eq!(old.frame_rate_high(), None);
        assert!(old.larp.quiet_logs);
        let empty: Settings = toml::from_str("").expect("parses");
        assert_eq!(empty.larp_frame_rate_high, None);
        // Unset, it is not written.
        let text = toml::to_string(&Settings::default()).expect("serializes");
        assert!(!text.contains("larp_frame_rate_high"), "{text}");
        // Only 120 and 240 are caps; any other stored number reads as none.
        for (value, cap) in [(120, Some(120)), (240, Some(240)), (77, None), (0, None)] {
            let loaded: Settings =
                toml::from_str(&format!("larp_frame_rate_high = {value}\n")).expect("parses");
            assert_eq!(loaded.larp_frame_rate_high, Some(value));
            assert_eq!(loaded.frame_rate_high(), cap, "{value}");
        }
        // Set, it survives TOML beside the tables that follow it.
        let set = Settings {
            larp_frame_rate_high: Some(240),
            larp_flags: [("LARP_CONTROLS".to_string(), "pad".to_string())].into(),
            ..Default::default()
        };
        let text = toml::to_string(&set).expect("serializes");
        assert!(text.contains("larp_frame_rate_high = 240"), "{text}");
        assert_eq!(toml::from_str::<Settings>(&text).expect("parses"), set);
        assert_eq!(HIGH_FPS_CAPS, [120, 240]);
    }

    /// The clone is the chosen folder, else the one above larp.exe, else
    /// larp's home when that is a clone (a temp home, never a real folder).
    #[test]
    fn the_larp_repo_is_found_from_the_choice_larp_exe_or_the_home() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("home");
        let repo = dir.path().join("larp");
        std::fs::create_dir_all(repo.join(".git")).expect("a .git");
        std::fs::write(repo.join(".larp-root"), "").expect("a marker");
        let exe = repo.join("target").join("release").join("larp.exe");
        std::fs::create_dir_all(exe.parent().expect("a dir")).expect("dirs");
        std::fs::write(&exe, b"MZ").expect("an exe");
        let mut settings = Settings {
            larp_exe: Some(exe),
            ..Default::default()
        };
        assert_eq!(settings.resolved_larp_repo_in(&home), Some(repo.clone()));
        // A chosen folder wins when it is a larp repo...
        let other = dir.path().join("other");
        std::fs::create_dir_all(other.join(".git")).expect("a .git");
        std::fs::write(other.join(".larp-root"), "").expect("a marker");
        settings.larp_repo = Some(other.clone());
        assert_eq!(settings.resolved_larp_repo_in(&home), Some(other));
        // ...and is skipped when it is not.
        settings.larp_repo = Some(dir.path().to_path_buf());
        assert_eq!(settings.resolved_larp_repo_in(&home), Some(repo));
        // With no larp.exe and no choice: the home, when it is a clone.
        let bare = Settings::default();
        assert_eq!(bare.resolved_larp_repo_in(&home), None);
        std::fs::create_dir_all(home.join(".git")).expect("a .git");
        assert_eq!(bare.resolved_larp_repo_in(&home), None, "no marker yet");
        std::fs::write(home.join(".larp-root"), "").expect("a marker");
        assert_eq!(bare.resolved_larp_repo_in(&home), Some(home.clone()));
        // A release package (bin\larp.exe, no .git) is not a clone.
        let package = dir.path().join("package");
        std::fs::create_dir_all(package.join("bin")).expect("bin");
        std::fs::write(package.join("bin").join("larp.exe"), b"MZ").expect("an exe");
        assert_eq!(bare.resolved_larp_repo_in(&package), None);
    }

    /// The exact environment of the larp options, in order: the display mode
    /// always, then `LARP_LOG=warn` with quiet logs. The six options that
    /// live in larp's settings.ini pass no environment at all.
    #[test]
    fn the_larp_options_env_is_exact() {
        let of = |items: &[(&str, &str)]| -> Vec<(String, String)> {
            items
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        // Defaults: only the display mode.
        assert_eq!(
            LarpOptions::default().to_env(),
            of(&[("LARP_DISPLAY_MODE", "borderless")])
        );
        // Every value of the display mode (the old Fullscreen is borderless:
        // larp has no exclusive fullscreen).
        for (display, text) in [
            (LarpDisplay::Borderless, "borderless"),
            (LarpDisplay::Fullscreen, "borderless"),
            (LarpDisplay::Windowed, "windowed"),
        ] {
            let options = LarpOptions {
                display,
                ..Default::default()
            };
            assert_eq!(options.to_env(), of(&[("LARP_DISPLAY_MODE", text)]));
        }
        // Quiet logs.
        let quiet = LarpOptions {
            quiet_logs: true,
            ..Default::default()
        };
        assert_eq!(
            quiet.to_env(),
            of(&[("LARP_DISPLAY_MODE", "borderless"), ("LARP_LOG", "warn")])
        );
        // Everything chosen: the settings.ini options add nothing.
        let all = LarpOptions {
            display: LarpDisplay::Fullscreen,
            fps_cap: LarpFpsCap::Fps40,
            upscaler: LarpUpscaler::Dlss,
            upscaler_quality: LarpUpscalerQuality::UltraPerformance,
            frame_generation: LarpFrameGen::X3,
            reflex: LarpReflex::Boost,
            profile: LarpProfile::SeriesS,
            textures: LarpTextures::Optimized,
            quiet_logs: true,
        };
        assert_eq!(
            all.to_env(),
            of(&[("LARP_DISPLAY_MODE", "borderless"), ("LARP_LOG", "warn")])
        );
        // The face fix is not an option: the launch adds it (launch.rs).
        assert!(all.to_env().iter().all(|(key, _)| !matches!(
            key.as_str(),
            "LARP_HOST_MAX_WAVE"
                | "LARP_FRAME_RATE"
                | "LARP_UPSCALER"
                | "LARP_UPSCALER_SCALE"
                | "LARP_FRAME_GENERATION"
                | "LARP_REFLEX"
                | "LARP_TEXTURE_DETAIL"
        )));
    }

    /// The settings.ini value of every launcher choice, and back.
    #[test]
    fn the_choices_map_to_settings_ini_values_and_back() {
        fn round<T: Copy + PartialEq + std::fmt::Debug>(
            all: &[T],
            to: fn(T) -> &'static str,
            from: fn(&str) -> Option<T>,
            expected: &[&str],
        ) {
            let texts: Vec<&str> = all.iter().map(|choice| to(*choice)).collect();
            assert_eq!(texts, expected);
            for choice in all {
                assert_eq!(from(to(*choice)), Some(*choice));
                assert_eq!(from(&to(*choice).to_uppercase()), Some(*choice));
            }
            assert_eq!(from("no such value"), None);
        }
        round(
            &LarpFpsCap::ALL,
            LarpFpsCap::ini_value,
            LarpFpsCap::from_ini,
            &["default", "30", "40", "60"],
        );
        round(
            &LarpUpscaler::ALL,
            LarpUpscaler::ini_value,
            LarpUpscaler::from_ini,
            &["default", "fsr", "dlss", "off"],
        );
        round(
            &LarpUpscalerQuality::ALL,
            LarpUpscalerQuality::ini_value,
            LarpUpscalerQuality::from_ini,
            &[
                "default",
                "quality",
                "balanced",
                "performance",
                "ultra performance",
            ],
        );
        round(
            &LarpFrameGen::ALL,
            LarpFrameGen::ini_value,
            LarpFrameGen::from_ini,
            &["default", "off", "2x", "3x", "4x"],
        );
        round(
            &LarpReflex::ALL,
            LarpReflex::ini_value,
            LarpReflex::from_ini,
            &["default", "off", "on", "boost"],
        );
        // Textures: Quality is `default`, Optimized one level down; the
        // file's other values show as the nearer choice.
        assert_eq!(LarpTextures::Quality.ini_value(), "default");
        assert_eq!(LarpTextures::Optimized.ini_value(), "1 level down");
        assert_eq!(
            LarpTextures::from_ini("default"),
            Some(LarpTextures::Quality)
        );
        assert_eq!(LarpTextures::from_ini("full"), Some(LarpTextures::Quality));
        assert_eq!(
            LarpTextures::from_ini("1 level down"),
            Some(LarpTextures::Optimized)
        );
        assert_eq!(
            LarpTextures::from_ini("2 levels down"),
            Some(LarpTextures::Optimized)
        );
        assert_eq!(LarpTextures::from_ini("3 levels down"), None);
    }

    /// The exact arguments of the larp options: nothing by default, the
    /// Series S profile as `--console series-s`, and never a
    /// `--stream-budget`, whichever textures choice is made.
    #[test]
    fn the_larp_options_args_are_exact() {
        let args =
            |items: &[&str]| -> Vec<String> { items.iter().map(|s| s.to_string()).collect() };
        assert_eq!(LarpOptions::default().to_args(), Vec::<String>::new());
        for profile in LarpProfile::ALL {
            let options = LarpOptions {
                profile,
                ..Default::default()
            };
            let expected = match profile {
                LarpProfile::SeriesX => args(&[]),
                LarpProfile::SeriesS => args(&["--console", "series-s"]),
            };
            assert_eq!(options.to_args(), expected);
        }
        let quality = LarpOptions {
            textures: LarpTextures::Quality,
            ..Default::default()
        };
        assert!(quality.to_args().is_empty());
        // Optimized textures are texture_detail in settings.ini only: no
        // argument, so larp's own automatic stream budget stays in charge.
        let optimized = LarpOptions {
            textures: LarpTextures::Optimized,
            ..Default::default()
        };
        assert!(optimized.to_args().is_empty());
        let both = LarpOptions {
            profile: LarpProfile::SeriesS,
            textures: LarpTextures::Optimized,
            ..Default::default()
        };
        assert_eq!(both.to_args(), args(&["--console", "series-s"]));
        for textures in LarpTextures::ALL {
            for profile in LarpProfile::ALL {
                let options = LarpOptions {
                    profile,
                    textures,
                    ..Default::default()
                };
                assert!(
                    !options.to_args().contains(&"--stream-budget".to_string()),
                    "{textures:?} {profile:?}"
                );
            }
        }
        // A switch that is environment only adds no argument.
        let env_only = LarpOptions {
            quiet_logs: true,
            ..Default::default()
        };
        assert!(env_only.to_args().is_empty());
        // The labels the window shows.
        assert_eq!(LarpProfile::SeriesX.label(), "Series X (4K output)");
        assert_eq!(LarpProfile::SeriesS.label(), "Series S (1080p, less VRAM)");
        assert_eq!(
            LarpTextures::ALL.map(LarpTextures::label),
            ["Quality textures", "Optimized textures (less VRAM)"]
        );
    }

    /// The larp options survive TOML (as a `[larp]` table), and a file
    /// written before they existed — or with only some of them — loads with
    /// the defaults (the user's real file has none).
    #[test]
    fn the_larp_options_round_trip_and_old_files_get_defaults() {
        let settings = Settings {
            larp: LarpOptions {
                display: LarpDisplay::Windowed,
                fps_cap: LarpFpsCap::Fps60,
                upscaler: LarpUpscaler::Fsr,
                upscaler_quality: LarpUpscalerQuality::Balanced,
                frame_generation: LarpFrameGen::X2,
                reflex: LarpReflex::Boost,
                profile: LarpProfile::SeriesS,
                textures: LarpTextures::Optimized,
                quiet_logs: true,
            },
            ..Default::default()
        };
        let text = toml::to_string(&settings).expect("serializes");
        assert!(text.contains("[larp]"), "{text}");
        let back: Settings = toml::from_str(&text).expect("parses");
        assert_eq!(back, settings);
        // No `larp` at all.
        let old: Settings =
            toml::from_str("launch_target = \"Larp\"\nconsole = 'SeriesS'\n").expect("parses");
        assert_eq!(old.larp, LarpOptions::default());
        assert_eq!(old.larp.display, LarpDisplay::Borderless);
        assert_eq!(old.larp.fps_cap, LarpFpsCap::GameDefault);
        assert_eq!(old.larp.upscaler, LarpUpscaler::GameDefault);
        assert_eq!(old.larp.upscaler_quality, LarpUpscalerQuality::GameDefault);
        assert_eq!(old.larp.frame_generation, LarpFrameGen::GameDefault);
        assert_eq!(old.larp.reflex, LarpReflex::GameDefault);
        assert_eq!(old.larp.profile, LarpProfile::SeriesX);
        assert_eq!(old.larp.textures, LarpTextures::Quality);
        assert!(!old.larp.quiet_logs);
        // Only some of them.
        let some: Settings = toml::from_str("[larp]\nfps_cap = 'Fps30'\n").expect("parses");
        assert_eq!(some.larp.fps_cap, LarpFpsCap::Fps30);
        assert_eq!(some.larp.display, LarpDisplay::Borderless);
        // An old `[larp]` table (the five options before the Memory ones)
        // keeps its values and gets the Memory defaults.
        let table: Settings = toml::from_str(
            "[larp]\ndisplay = 'Borderless'\nfps_cap = 'Fps60'\nupscaler = 'Fsr'\n\
             upscaler_quality = 'GameDefault'\nframe_generation = 'GameDefault'\n",
        )
        .expect("parses");
        assert_eq!(table.larp.fps_cap, LarpFpsCap::Fps60);
        assert_eq!(table.larp.upscaler, LarpUpscaler::Fsr);
        assert_eq!(table.larp.profile, LarpProfile::SeriesX);
        assert_eq!(table.larp.textures, LarpTextures::Quality);
        assert!(!table.larp.quiet_logs);
    }

    /// A key the settings no longer have (the AMD face fix was never a
    /// shipped option, but a file may carry it) is ignored, not an error.
    #[test]
    fn unknown_larp_keys_in_a_settings_file_are_ignored() {
        let file: Settings =
            toml::from_str("[larp]\namd_face_fix = true\nquiet_logs = true\nfps_cap = 'Fps40'\n")
                .expect("parses");
        assert!(file.larp.quiet_logs);
        assert_eq!(file.larp.fps_cap, LarpFpsCap::Fps40);
    }

    /// The two keys the Textures choice replaced (`stream_budget`,
    /// `texture_detail`, from the previous build) are ignored: the file loads
    /// with Quality textures and keeps its other options.
    #[test]
    fn the_replaced_texture_keys_in_an_old_larp_table_are_ignored() {
        let file: Settings = toml::from_str(
            "[larp]\nfps_cap = 'Fps60'\nprofile = 'SeriesS'\nstream_budget = 'Mb3000'\n\
             texture_detail = 'OneDown'\nquiet_logs = true\n",
        )
        .expect("parses");
        assert_eq!(file.larp.textures, LarpTextures::Quality);
        assert_eq!(file.larp.fps_cap, LarpFpsCap::Fps60);
        assert_eq!(file.larp.profile, LarpProfile::SeriesS);
        assert!(file.larp.quiet_logs);
        assert!(file.larp.to_args().contains(&"series-s".to_string()));
        assert!(!file.larp.to_args().contains(&"--stream-budget".to_string()));
        assert!(
            file.larp
                .to_env()
                .iter()
                .all(|(key, _)| key != "LARP_TEXTURE_DETAIL")
        );
    }

    /// The Reflex labels and the Auto upscaler's label on each make of card.
    #[test]
    fn reflex_and_vendor_labels() {
        assert_eq!(
            LarpReflex::ALL.map(LarpReflex::label),
            ["Game default", "Off", "On", "Boost"]
        );
        let auto = LarpUpscaler::GameDefault;
        assert_eq!(auto.label_on(Some(GpuVendor::Amd)), "Auto (FSR)");
        assert_eq!(auto.label_on(Some(GpuVendor::Nvidia)), "Auto (DLSS)");
        assert_eq!(auto.label_on(Some(GpuVendor::Other)), auto.label());
        assert_eq!(auto.label_on(None), auto.label());
        assert_eq!(LarpUpscaler::Dlss.label_on(Some(GpuVendor::Amd)), "DLSS");
    }

    fn vendor_adapter(name: &str, vendor_id: u32, luid: u64) -> AdapterInfo {
        let mut card = adapter(name, luid, 16 << 30);
        card.vendor_id = vendor_id;
        card
    }

    /// The vendor follows the adapter the launch would use: the chosen LUID,
    /// else the recommended one, else the first hardware adapter.
    #[test]
    fn the_active_vendor_follows_the_adapter_the_launch_uses() {
        assert_eq!(GpuVendor::from_vendor_id(0x1002), GpuVendor::Amd);
        assert_eq!(GpuVendor::from_vendor_id(0x10DE), GpuVendor::Nvidia);
        assert_eq!(GpuVendor::from_vendor_id(0x8086), GpuVendor::Intel);
        assert_eq!(GpuVendor::from_vendor_id(0x1234), GpuVendor::Other);
        let amd = vendor_adapter("AMD Radeon RX 9070 XT", 0x1002, 1);
        let nvidia = vendor_adapter("NVIDIA GeForce RTX 4080", 0x10DE, 2);
        let mut settings = Settings::default();
        // No adapters (scan running or nothing found): no vendor.
        assert_eq!(active_vendor(&settings, &[]), None);
        assert!(active_adapter(&settings, &[]).is_none());
        // Auto: the first SM 6.6 hardware adapter (DXGI's order).
        let both = [amd.clone(), nvidia.clone()];
        assert_eq!(active_vendor(&settings, &both), Some(GpuVendor::Amd));
        assert_eq!(
            active_vendor(&settings, &[nvidia.clone(), amd.clone()]),
            Some(GpuVendor::Nvidia)
        );
        // A chosen LUID wins, whatever the order.
        settings.adapter = Adapter::Luid(2);
        assert_eq!(active_vendor(&settings, &both), Some(GpuVendor::Nvidia));
        assert_eq!(
            active_adapter(&settings, &both).map(|card| card.name.as_str()),
            Some("NVIDIA GeForce RTX 4080")
        );
        // A chosen LUID that is no longer there falls back to the pick.
        settings.adapter = Adapter::Luid(99);
        assert_eq!(active_vendor(&settings, &both), Some(GpuVendor::Amd));
        // Software adapters are skipped while a hardware one exists.
        settings.adapter = Adapter::Auto;
        let mut software = vendor_adapter("Microsoft Basic Render Driver", 0x1414, 3);
        software.is_hardware = false;
        assert_eq!(
            active_vendor(&settings, &[software.clone(), nvidia.clone()]),
            Some(GpuVendor::Nvidia)
        );
        // Without SM 6.6 the hardware adapter with the most VRAM, which
        // `pick_recommended` already chooses.
        let mut old = nvidia.clone();
        old.sm66 = false;
        assert_eq!(
            active_vendor(&settings, &[software, old]),
            Some(GpuVendor::Nvidia)
        );
        // Another make is `Other`.
        let intel = vendor_adapter("Intel Arc A770", 0x8086, 4);
        assert_eq!(active_vendor(&settings, &[intel]), Some(GpuVendor::Intel));
    }

    /// DLSS and frame generation beyond 2x are NVIDIA's; the check wants a
    /// hardware adapter from NVIDIA (vendor 0x10DE).
    #[test]
    fn nvidia_choices_need_an_nvidia_hardware_adapter() {
        assert!(!has_nvidia_adapter(&[]));
        assert!(!has_nvidia_adapter(&adapters()), "the fixtures are AMD");
        let mut nvidia = adapter("NVIDIA GeForce RTX 4080", 0x10DE_0001, 16 << 30);
        nvidia.vendor_id = 0x10DE;
        assert!(has_nvidia_adapter(&[
            adapter("AMD", 1, 1 << 30),
            nvidia.clone()
        ]));
        nvidia.is_hardware = false;
        assert!(
            !has_nvidia_adapter(&[nvidia]),
            "a software adapter does not count"
        );
        assert!(LarpUpscaler::Dlss.needs_nvidia());
        assert!(!LarpUpscaler::Fsr.needs_nvidia() && !LarpUpscaler::Off.needs_nvidia());
        assert!(LarpFrameGen::X3.needs_nvidia() && LarpFrameGen::X4.needs_nvidia());
        assert!(!LarpFrameGen::X2.needs_nvidia() && !LarpFrameGen::Off.needs_nvidia());
    }

    #[test]
    fn long_paths_keep_their_ends() {
        let path = r"C:\Games\A Very Long Games Folder Name\title.exe";
        let short = truncate_middle(path, 40);
        assert!(short.starts_with(r"C:\Games\A V"));
        assert!(short.ends_with(r"title.exe"));
        assert!(short.chars().count() <= 41);
        assert_eq!(truncate_middle("short.exe", 40), "short.exe");
    }

    #[test]
    fn community_port_settings_round_trip_and_load_older_toml() {
        use crate::ports::PortId;

        let legacy: Settings =
            toml::from_str("close_on_launch = false\n").expect("legacy settings.toml loads");
        assert!(!legacy.close_on_launch);
        assert_eq!(legacy.darner_home, None);
        assert_eq!(legacy.larp_amd_home, None);
        assert_eq!(legacy.minixs_home, None);
        assert_eq!(legacy.port_home_dir(PortId::Darner), darner_home());
        assert_eq!(legacy.port_home_dir(PortId::LarpAmd), larp_amd_home());
        assert_eq!(legacy.port_home_dir(PortId::MiniXs), minixs_home());
        assert_eq!(legacy.port_last_check(PortId::Darner), None);

        let mut configured = Settings {
            darner_home: Some(PathBuf::from(r"D:\Ports\Darner")),
            larp_amd_home: Some(PathBuf::from(r"D:\Ports\larp-amd")),
            minixs_home: Some(PathBuf::from(r"D:\Ports\MiniXS")),
            ..Default::default()
        };
        configured.set_port_last_check(PortId::Darner, 100);
        configured.set_port_last_check(PortId::LarpAmd, 200);
        configured.set_port_last_check(PortId::MiniXs, 300);

        let encoded = toml::to_string(&configured).expect("serialize settings");
        let decoded: Settings = toml::from_str(&encoded).expect("deserialize settings");
        assert_eq!(
            decoded.port_home_dir(PortId::Darner),
            PathBuf::from(r"D:\Ports\Darner")
        );
        assert_eq!(
            decoded.port_home_dir(PortId::LarpAmd),
            PathBuf::from(r"D:\Ports\larp-amd")
        );
        assert_eq!(
            decoded.port_home_dir(PortId::MiniXs),
            PathBuf::from(r"D:\Ports\MiniXS")
        );
        assert_eq!(decoded.port_last_check(PortId::Darner), Some(100));
        assert_eq!(decoded.port_last_check(PortId::LarpAmd), Some(200));
        assert_eq!(decoded.port_last_check(PortId::MiniXs), Some(300));
    }
}
