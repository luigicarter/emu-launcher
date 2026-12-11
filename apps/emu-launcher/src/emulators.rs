//! The emulators the launcher knows, as the tabs of its top bar. Adding one
//! means adding a variant here and a page module that draws it (see
//! [`crate::larp_page`] for larp's, [`crate::vodka_page`] for VODKA's).

use eframe::egui;

use crate::gpu::{self, AdapterInfo};
use crate::self_update::{self, SelfUpdater};
use crate::settings::{self, GpuVendor, Settings};
use crate::style;
use crate::vodka_release;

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
    /// VODKA, skuza's NVIDIA-only fork of larp ([`crate::vodka_release`]).
    Vodka,
}

impl Emulator {
    /// Every emulator, in tab order.
    pub const ALL: [Emulator; 2] = [Emulator::Larp, Emulator::Vodka];

    /// The emulator's name (also the folder name under `logs\`).
    pub fn name(self) -> &'static str {
        match self {
            Emulator::Larp => "larp",
            Emulator::Vodka => "vodka",
        }
    }

    /// The tab's label.
    pub fn label(self) -> &'static str {
        match self {
            Emulator::Larp => "larp",
            Emulator::Vodka => "VODKA",
        }
    }
}

/// Whether an emulator can be used now: `Err` is why not, as the hover text of
/// its greyed-out tab.
pub type Availability = Result<(), String>;

/// The reason of a tab that is greyed out only while the GPU scan runs: it is
/// not a "no", so an active tab is not sent back to larp for it.
pub const DETECTING: &str = "Detecting GPU…";

/// What a debug build is told to pretend the graphics card is:
/// `EMU_LAUNCHER_DEMO_VENDOR=nvidia` makes [`availability`] see an NVIDIA card,
/// so the VODKA page can be looked at on any PC. Nothing else changes (no
/// launch, no install). A release build has no such switch: this is always
/// `None` there.
pub fn demo_vendor() -> Option<GpuVendor> {
    #[cfg(debug_assertions)]
    {
        demo_vendor_from(std::env::var("EMU_LAUNCHER_DEMO_VENDOR").ok().as_deref())
    }
    #[cfg(not(debug_assertions))]
    {
        None
    }
}

/// What the demo switch's value asks for (`nvidia`, any case; anything else
/// does nothing).
#[cfg(debug_assertions)]
fn demo_vendor_from(value: Option<&str>) -> Option<GpuVendor> {
    value
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("nvidia"))
        .then_some(GpuVendor::Nvidia)
}

/// Whether `emulator` can be used on a card of `vendor` (`None`: not known
/// yet); `scanning` is the GPU scan still running. larp runs on anything;
/// VODKA is NVIDIA's alone ([`vodka_release::supported`]).
pub fn availability_for(
    emulator: Emulator,
    vendor: Option<GpuVendor>,
    scanning: bool,
) -> Availability {
    match emulator {
        Emulator::Larp => Ok(()),
        Emulator::Vodka if scanning => Err(DETECTING.to_string()),
        Emulator::Vodka => vodka_release::supported(vendor),
    }
}

/// [`availability_for`] with the card the launch would use
/// ([`settings::active_vendor`], or the debug demo switch's, [`demo_vendor`]).
pub fn availability(
    emulator: Emulator,
    settings: &Settings,
    adapters: &[AdapterInfo],
    scanning: bool,
) -> Availability {
    let vendor = demo_vendor().or_else(|| settings::active_vendor(settings, adapters));
    availability_for(emulator, vendor, scanning)
}

/// Every emulator with its availability, in tab order.
pub fn availabilities(
    settings: &Settings,
    adapters: &[AdapterInfo],
    scanning: bool,
) -> Vec<(Emulator, Availability)> {
    Emulator::ALL
        .iter()
        .map(|&emulator| {
            (
                emulator,
                availability(emulator, settings, adapters, scanning),
            )
        })
        .collect()
}

/// Switches `active` back to larp when it cannot be used on this card (it was
/// changed to an AMD one, say). A tab that is only greyed out while the GPU is
/// being detected ([`DETECTING`]) stays: the scan may run again under a page
/// that is open. Returns whether it switched.
pub fn settle_active(active: &mut Emulator, availability: &[(Emulator, Availability)]) -> bool {
    let unavailable = availability.iter().any(|(emulator, result)| {
        emulator == active && result.as_ref().is_err_and(|why| why != DETECTING)
    });
    if unavailable {
        *active = Emulator::default();
    }
    unavailable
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

/// The top bar: "emu launcher" and one pill per emulator on the left (a
/// greyed-out one, with its reason on hover, when `availability` says it
/// cannot be used; an active one that cannot is switched back to larp first);
/// on the right the active GPU as a chip, the launcher's version menu and,
/// when a newer launcher exists, its update button. The panel around it is
/// [`panel_frame`]; a line under it carries the update's notes and errors.
pub fn top_bar(
    ui: &mut egui::Ui,
    active: &mut Emulator,
    gpu: &str,
    updater: &mut SelfUpdater,
    availability: &[(Emulator, Availability)],
) {
    settle_active(active, availability);
    ui.horizontal(|ui| {
        ui.set_min_height(32.0);
        ui.add(
            egui::Label::new(style::semibold(ui, "emu launcher", 16.0).color(style::TEXT))
                .selectable(false),
        );
        ui.add_space(8.0);
        for emulator in Emulator::ALL {
            let unavailable = availability
                .iter()
                .find(|(candidate, _)| *candidate == emulator)
                .and_then(|(_, result)| result.as_ref().err());
            match unavailable {
                Some(reason) => {
                    style::pill_disabled(ui, emulator.label(), reason);
                }
                None => {
                    if style::pill(ui, emulator.label(), *active == emulator).clicked() {
                        *active = emulator;
                    }
                }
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
    fn the_registry_lists_larp_then_vodka() {
        assert_eq!(Emulator::ALL, [Emulator::Larp, Emulator::Vodka]);
        assert_eq!(Emulator::default(), Emulator::Larp);
        // The names are the folders under logs\, the labels the tabs'.
        assert_eq!(Emulator::Larp.name(), "larp");
        assert_eq!(Emulator::Vodka.name(), "vodka");
        assert_eq!(Emulator::Larp.label(), "larp");
        assert_eq!(Emulator::Vodka.label(), "VODKA");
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

    /// One pass of the top bar (`events` are the pointer's); every text drawn
    /// with where it is and how big.
    fn run_bar(
        ctx: &egui::Context,
        active: &mut Emulator,
        availability: &[(Emulator, Availability)],
        events: Vec<egui::Event>,
    ) -> Vec<(String, egui::Pos2, egui::Vec2)> {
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
        let mut updater = SelfUpdater::new(std::path::PathBuf::from(r"D:\Tools\emu-launcher.exe"));
        let mut output = ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                top_bar(
                    ui,
                    active,
                    "AMD Radeon RX 9070 XT · 16 GB",
                    &mut updater,
                    availability,
                );
            },
        );
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut texts);
        }
        texts
    }

    fn names(texts: &[(String, egui::Pos2, egui::Vec2)]) -> Vec<&str> {
        texts.iter().map(|(text, _, _)| text.as_str()).collect()
    }

    /// The pointer pressed and released at the middle of `text`.
    fn click_on(texts: &[(String, egui::Pos2, egui::Vec2)], text: &str) -> Vec<egui::Event> {
        let (_, at, size) = texts
            .iter()
            .find(|(candidate, _, _)| candidate == text)
            .unwrap_or_else(|| panic!("{text} in {:?}", names(texts)));
        let pos = *at + *size / 2.0;
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        vec![egui::Event::PointerMoved(pos), press(true), press(false)]
    }

    const AMD_TEXT: &str = "VODKA runs on NVIDIA GeForce RTX cards only: AMD Radeon cards crash \
         in its shader compiler. Use larp's AMD build.";

    #[test]
    fn vodka_is_unavailable_on_amd_and_intel_while_scanning_and_with_no_card() {
        let amd = [card("AMD Radeon RX 9070 XT", 16 << 30, true)];
        let settings = Settings::default();
        let found = availabilities(&settings, &amd, false);
        assert_eq!(found[0], (Emulator::Larp, Ok(())));
        assert_eq!(found[1], (Emulator::Vodka, Err(AMD_TEXT.to_string())));
        let intel = [AdapterInfo {
            vendor_id: 0x8086,
            ..card("Intel Arc B580", 12 << 30, true)
        }];
        let found = availabilities(&settings, &intel, false);
        assert!(
            found[1]
                .1
                .as_ref()
                .is_err_and(|why| why.contains("Intel Arc")),
            "{found:?}"
        );
        // While the scan runs it says so, whatever the (empty) list holds.
        let found = availabilities(&settings, &[], true);
        assert_eq!(
            found[1],
            (Emulator::Vodka, Err("Detecting GPU…".to_string()))
        );
        // Scanned and nothing found.
        let found = availabilities(&settings, &[], false);
        assert_eq!(
            found[1],
            (
                Emulator::Vodka,
                Err("No graphics card detected yet.".to_string())
            )
        );
        // larp is available on every card.
        assert!(availabilities(&settings, &amd, true).contains(&(Emulator::Larp, Ok(()))));
    }

    #[test]
    fn vodka_is_available_on_an_nvidia_card_the_launch_would_use() {
        let nvidia = AdapterInfo {
            vendor_id: 0x10DE,
            luid: 2,
            ..card("NVIDIA GeForce RTX 4070", 12 << 30, true)
        };
        let amd = card("AMD Radeon RX 9070 XT", 16 << 30, true);
        let settings = Settings::default();
        let found = availabilities(&settings, std::slice::from_ref(&nvidia), false);
        assert_eq!(found[1], (Emulator::Vodka, Ok(())));
        // With both cards the one the settings choose decides.
        let both = [amd.clone(), nvidia.clone()];
        let on_nvidia = Settings {
            adapter: settings::Adapter::Luid(nvidia.luid),
            ..Settings::default()
        };
        assert_eq!(
            availability(Emulator::Vodka, &on_nvidia, &both, false),
            Ok(())
        );
        let on_amd = Settings {
            adapter: settings::Adapter::Luid(amd.luid),
            ..Settings::default()
        };
        assert_eq!(
            availability(Emulator::Vodka, &on_amd, &both, false),
            Err(AMD_TEXT.to_string())
        );
    }

    #[test]
    fn an_active_vodka_is_switched_back_to_larp_when_it_becomes_unavailable() {
        let unavailable = [
            (Emulator::Larp, Ok(())),
            (Emulator::Vodka, Err(AMD_TEXT.to_string())),
        ];
        let available = [(Emulator::Larp, Ok(())), (Emulator::Vodka, Ok(()))];
        let mut active = Emulator::Vodka;
        assert!(!settle_active(&mut active, &available));
        assert_eq!(active, Emulator::Vodka);
        assert!(settle_active(&mut active, &unavailable));
        assert_eq!(active, Emulator::Larp);
        // larp stays.
        assert!(!settle_active(&mut active, &unavailable));
        // While the GPU is being detected an active tab stays (the scan can
        // run again under an open page); only a real "no" sends it back.
        let detecting = [
            (Emulator::Larp, Ok(())),
            (Emulator::Vodka, Err(DETECTING.to_string())),
        ];
        let mut active = Emulator::Vodka;
        assert!(!settle_active(&mut active, &detecting));
        assert_eq!(active, Emulator::Vodka);
        let ctx = egui::Context::default();
        run_bar(&ctx, &mut active, &detecting, Vec::new());
        assert_eq!(active, Emulator::Vodka, "the bar keeps it too");
        // For a real "no" the top bar settles it too.
        let ctx = egui::Context::default();
        let mut active = Emulator::Vodka;
        run_bar(&ctx, &mut active, &unavailable, Vec::new());
        assert_eq!(active, Emulator::Larp);
    }

    #[test]
    fn the_top_bar_draws_the_emulator_tabs_and_the_gpu() {
        let ctx = egui::Context::default();
        let mut active = Emulator::default();
        let both = [(Emulator::Larp, Ok(())), (Emulator::Vodka, Ok(()))];
        let texts = run_bar(&ctx, &mut active, &both, Vec::new());
        let texts = names(&texts);
        assert!(texts.contains(&"larp"), "{texts:?}");
        assert!(texts.contains(&"VODKA"), "{texts:?}");
        assert!(
            texts.contains(&"AMD Radeon RX 9070 XT · 16 GB"),
            "{texts:?}"
        );
        assert_eq!(active, Emulator::Larp);
    }

    #[test]
    fn the_vodka_tab_is_drawn_greyed_out_and_not_clickable_on_amd() {
        let ctx = egui::Context::default();
        let amd = [
            (Emulator::Larp, Ok(())),
            (Emulator::Vodka, Err(AMD_TEXT.to_string())),
        ];
        let mut active = Emulator::Larp;
        // A first pass lays the bar out (egui hits the last pass's layout).
        let texts = run_bar(&ctx, &mut active, &amd, Vec::new());
        assert!(
            names(&texts).contains(&"VODKA"),
            "drawn: {:?}",
            names(&texts)
        );
        let events = click_on(&texts, "VODKA");
        run_bar(&ctx, &mut active, &amd, events);
        assert_eq!(active, Emulator::Larp, "a greyed-out tab is not clickable");
        // Available, the same click selects it.
        let both = [(Emulator::Larp, Ok(())), (Emulator::Vodka, Ok(()))];
        let ctx = egui::Context::default();
        let texts = run_bar(&ctx, &mut active, &both, Vec::new());
        let events = click_on(&texts, "VODKA");
        run_bar(&ctx, &mut active, &both, events);
        assert_eq!(active, Emulator::Vodka);
    }

    #[test]
    fn a_disabled_pill_never_reports_a_click_and_is_faint() {
        let ctx = egui::Context::default();
        let run = |events: Vec<egui::Event>| {
            let mut clicked = false;
            let mut shown = Vec::new();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    let response = style::pill_disabled(ui, "VODKA", "Detecting GPU…");
                    clicked = response.clicked() || response.is_pointer_button_down_on();
                    shown.push(response.rect);
                },
            );
            output.textures_delta.clear();
            let mut colors = Vec::new();
            fn walk(shape: &egui::epaint::Shape, out: &mut Vec<(String, egui::Color32)>) {
                match shape {
                    egui::epaint::Shape::Text(text) => out.push((
                        text.galley.text().to_string(),
                        text.override_text_color
                            .or_else(|| text.galley.job.sections.first().map(|s| s.format.color))
                            .unwrap_or(egui::Color32::PLACEHOLDER),
                    )),
                    egui::epaint::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                    _ => {}
                }
            }
            for clipped in &output.shapes {
                walk(&clipped.shape, &mut colors);
            }
            (clicked, shown[0], colors)
        };
        let (_, rect, _) = run(Vec::new());
        let pos = rect.center();
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let (clicked, _, colors) = run(vec![
            egui::Event::PointerMoved(pos),
            press(true),
            press(false),
        ]);
        assert!(!clicked, "no click, no press");
        assert_eq!(colors, [("VODKA".to_string(), style::FAINT)]);
        // The enabled pill, in the same place, does report it.
        let mut enabled_clicked = false;
        let ctx = egui::Context::default();
        for events in [
            Vec::new(),
            vec![egui::Event::PointerMoved(pos), press(true), press(false)],
        ] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    enabled_clicked = style::pill(ui, "VODKA", false).clicked();
                },
            );
            output.textures_delta.clear();
        }
        assert!(enabled_clicked, "the control: a normal pill is clicked");
    }

    /// The reason is the greyed-out tab's hover text: with the pointer on it
    /// (and the tooltip delay gone) the text is drawn.
    #[test]
    fn hovering_the_greyed_out_tab_shows_the_reason() {
        let ctx = egui::Context::default();
        ctx.global_style_mut(|style| style.interaction.tooltip_delay = 0.0);
        let amd = [
            (Emulator::Larp, Ok(())),
            (Emulator::Vodka, Err(AMD_TEXT.to_string())),
        ];
        let mut active = Emulator::Larp;
        let texts = run_bar(&ctx, &mut active, &amd, Vec::new());
        assert!(
            !names(&texts)
                .iter()
                .any(|t| t.contains("AMD Radeon cards crash")),
            "no tooltip before the pointer is there: {:?}",
            names(&texts)
        );
        let (_, at, size) = texts
            .iter()
            .find(|(text, _, _)| text == "VODKA")
            .expect("the tab");
        let pos = *at + *size / 2.0;
        // The pointer arrives, then rests for a few frames.
        let mut shown = Vec::new();
        for frame in 0..4 {
            let events = if frame == 0 {
                vec![egui::Event::PointerMoved(pos)]
            } else {
                Vec::new()
            };
            shown = run_bar(&ctx, &mut active, &amd, events);
        }
        assert!(
            names(&shown).contains(&AMD_TEXT),
            "the tooltip with the reason: {:?}",
            names(&shown)
        );
        assert_eq!(active, Emulator::Larp);
    }

    #[cfg(debug_assertions)]
    #[test]
    fn the_demo_vendor_switch_only_asks_for_nvidia_and_only_in_a_debug_build() {
        assert_eq!(demo_vendor_from(None), None);
        assert_eq!(demo_vendor_from(Some("")), None);
        assert_eq!(demo_vendor_from(Some("amd")), None);
        assert_eq!(demo_vendor_from(Some("nvidia")), Some(GpuVendor::Nvidia));
        assert_eq!(demo_vendor_from(Some(" NVIDIA ")), Some(GpuVendor::Nvidia));
        // The pure rule is the same with a card that is not NVIDIA's, so the
        // switch changes only what the availability sees.
        assert_eq!(
            availability_for(Emulator::Vodka, demo_vendor_from(Some("nvidia")), false),
            Ok(())
        );
        assert_eq!(
            availability_for(Emulator::Vodka, demo_vendor_from(Some("nope")), false),
            availability_for(Emulator::Vodka, None, false)
        );
        // With the switch unset the real card decides.
        if std::env::var_os("EMU_LAUNCHER_DEMO_VENDOR").is_none() {
            assert_eq!(demo_vendor(), None);
            let amd = [card("AMD Radeon RX 9070 XT", 16 << 30, true)];
            assert!(availability(Emulator::Vodka, &Settings::default(), &amd, false).is_err());
        }
    }

    /// A release build has no switch at all: the function that reads it is
    /// not compiled, and the demo vendor is always none.
    #[cfg(not(debug_assertions))]
    #[test]
    fn a_release_build_has_no_demo_vendor_switch() {
        assert_eq!(demo_vendor(), None);
    }
}
