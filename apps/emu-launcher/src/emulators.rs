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
    /// VODKA, skuza's fork of larp ([`crate::vodka_release`]).
    Vodka,
    /// TrustNo1's Darner port ([`crate::ports::PortId::Darner`]).
    Darner,
    /// iceboerg00's AMD-tuned larp fork ([`crate::ports::PortId::LarpAmd`]).
    LarpAmd,
    /// Androtim's low-VRAM MiniXS port ([`crate::ports::PortId::MiniXs`]).
    MiniXs,
}

impl Emulator {
    /// Every emulator, in tab order.
    pub const ALL: [Emulator; 5] = [
        Emulator::Larp,
        Emulator::Vodka,
        Emulator::Darner,
        Emulator::LarpAmd,
        Emulator::MiniXs,
    ];

    /// The emulator's name (also the folder name under `logs\`).
    pub fn name(self) -> &'static str {
        match self {
            Emulator::Larp => "larp",
            Emulator::Vodka => "vodka",
            Emulator::Darner => "darner",
            Emulator::LarpAmd => "larp-amd",
            Emulator::MiniXs => "minixs",
        }
    }

    /// The tab's label.
    pub fn label(self) -> &'static str {
        match self {
            Emulator::Larp => "larp",
            Emulator::Vodka => "VODKA",
            Emulator::Darner => "Darner",
            Emulator::LarpAmd => "larp-amd",
            Emulator::MiniXs => "MiniXS",
        }
    }

    /// Corresponding [`crate::ports::PortId`] for community ports.
    pub fn port_id(self) -> Option<crate::ports::PortId> {
        match self {
            Emulator::Darner => Some(crate::ports::PortId::Darner),
            Emulator::LarpAmd => Some(crate::ports::PortId::LarpAmd),
            Emulator::MiniXs => Some(crate::ports::PortId::MiniXs),
            Emulator::Larp | Emulator::Vodka => None,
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

/// What the demo switch's value asks for (`nvidia`, `amd`, or `intel`, any case;
/// anything else does nothing).
#[cfg(debug_assertions)]
fn demo_vendor_from(value: Option<&str>) -> Option<GpuVendor> {
    let trimmed = value?.trim();
    if trimmed.eq_ignore_ascii_case("nvidia") {
        Some(GpuVendor::Nvidia)
    } else if trimmed.eq_ignore_ascii_case("amd") {
        Some(GpuVendor::Amd)
    } else if trimmed.eq_ignore_ascii_case("intel") {
        Some(GpuVendor::Intel)
    } else {
        None
    }
}

/// Whether `emulator` can be used on an adapter with `vendor`, `sm66`, and
/// `mesh_shaders` (`None`: not known yet); `scanning` is the GPU scan still
/// running.
pub fn availability_for_adapter(
    emulator: Emulator,
    vendor: Option<GpuVendor>,
    sm66: bool,
    mesh_shaders: bool,
    scanning: bool,
) -> Availability {
    match emulator {
        Emulator::Larp => Ok(()),
        _ if scanning => Err(DETECTING.to_string()),
        Emulator::Vodka => vodka_release::supported_adapter(vendor, sm66, mesh_shaders),
        Emulator::Darner | Emulator::LarpAmd | Emulator::MiniXs => {
            let port = emulator.port_id().expect("port emulator has PortId");
            crate::ports::supported_adapter(port, vendor, sm66, mesh_shaders)
        }
    }
}

/// Whether `emulator` can be used on a card of `vendor` (`None`: not known
/// yet); `scanning` is the GPU scan still running (assumes SM 6.6 + mesh shaders).
pub fn availability_for(
    emulator: Emulator,
    vendor: Option<GpuVendor>,
    scanning: bool,
) -> Availability {
    availability_for_adapter(emulator, vendor, true, true, scanning)
}

/// [`availability_for_adapter`] with the card the launch would use: the debug
/// demo vendor override (as a modern DX12 Ultimate card), else the active
/// adapter's vendor, `sm66`, and `mesh_shaders`.
pub fn availability(
    emulator: Emulator,
    settings: &Settings,
    adapters: &[AdapterInfo],
    scanning: bool,
) -> Availability {
    if let Some(demo) = demo_vendor() {
        return availability_for(emulator, Some(demo), scanning);
    }
    match settings::active_adapter(settings, adapters) {
        Some(card) => availability_for_adapter(
            emulator,
            Some(GpuVendor::from_vendor_id(card.vendor_id)),
            card.sm66,
            card.mesh_shaders,
            scanning,
        ),
        None => availability_for_adapter(emulator, None, false, false, scanning),
    }
}

/// The GPU vendor the launcher acts on: the debug demo override (if any), else
/// the active adapter's vendor.
pub fn effective_vendor(settings: &Settings, adapters: &[AdapterInfo]) -> Option<GpuVendor> {
    demo_vendor().or_else(|| settings::active_vendor(settings, adapters))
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

fn draw_tabs(ui: &mut egui::Ui, active: &mut Emulator, availability: &[(Emulator, Availability)]) {
    for emulator in Emulator::ALL {
        let unavailable = availability
            .iter()
            .find(|(candidate, _)| *candidate == emulator)
            .and_then(|(_, result)| result.as_ref().err());
        match unavailable {
            Some(reason) => {
                style::tab_disabled(ui, emulator.label(), reason);
            }
            None => {
                if style::tab(ui, emulator.label(), *active == emulator).clicked() {
                    *active = emulator;
                }
            }
        }
    }
}

/// The top bar: a clean two-row desktop header with `"emu launcher"`, active
/// GPU chip and updater controls in Row 1, followed by flush desktop port tabs
/// resting on a full-width 1px border hairline in Row 2.
pub fn top_bar(
    ui: &mut egui::Ui,
    active: &mut Emulator,
    gpu: &str,
    updater: &mut SelfUpdater,
    availability: &[(Emulator, Availability)],
) {
    settle_active(active, availability);
    ui.horizontal(|ui| {
        ui.set_min_height(30.0);
        ui.add(
            egui::Label::new(style::semibold(ui, "emu launcher", 16.0).color(style::TEXT))
                .selectable(false),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // Right to left: the update button sits furthest right, then the
            // version, then the GPU.
            self_update::top_bar_controls(ui, updater);
            style::chip_with(ui, Some(style::glyph::DISPLAY), gpu, style::Tone::Muted);
        });
    });
    self_update::note_line(ui, updater);
    ui.add_space(6.0);

    let prev_spacing = ui.spacing().item_spacing.y;
    ui.spacing_mut().item_spacing.y = 0.0;
    let strip_top = ui.cursor().top();
    let strip_bottom = strip_top + 34.0;
    let hairline_left = ui.max_rect().left() - style::WINDOW_MARGIN as f32;
    let hairline_right = ui.max_rect().right() + style::WINDOW_MARGIN as f32;
    ui.painter().hline(
        hairline_left..=hairline_right,
        strip_bottom - 0.5,
        egui::Stroke::new(1.0, style::BORDER),
    );
    ui.horizontal_wrapped(|ui| {
        ui.set_min_height(34.0);
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.spacing_mut().item_spacing.y = 0.0;
        draw_tabs(ui, active, availability);
    });
    ui.spacing_mut().item_spacing.y = prev_spacing;
}

/// The frame of the top bar: `BAR` fill with bottom margin 0 so the port tabs
/// sit flush on the dividing border above the page background.
pub fn panel_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(style::BAR)
        .inner_margin(egui::Margin {
            left: style::WINDOW_MARGIN,
            right: style::WINDOW_MARGIN,
            top: 10,
            bottom: 0,
        })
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
    fn the_registry_lists_all_five_emulators() {
        assert_eq!(
            Emulator::ALL,
            [
                Emulator::Larp,
                Emulator::Vodka,
                Emulator::Darner,
                Emulator::LarpAmd,
                Emulator::MiniXs,
            ]
        );
        assert_eq!(Emulator::default(), Emulator::Larp);
        assert_eq!(Emulator::Larp.name(), "larp");
        assert_eq!(Emulator::Vodka.name(), "vodka");
        assert_eq!(Emulator::Darner.name(), "darner");
        assert_eq!(Emulator::LarpAmd.name(), "larp-amd");
        assert_eq!(Emulator::MiniXs.name(), "minixs");
        assert_eq!(Emulator::Larp.label(), "larp");
        assert_eq!(Emulator::Vodka.label(), "VODKA");
        assert_eq!(Emulator::Darner.label(), "Darner");
        assert_eq!(Emulator::LarpAmd.label(), "larp-amd");
        assert_eq!(Emulator::MiniXs.label(), "MiniXS");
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
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(980.0, 200.0),
                )),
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

    const INTEL_TEXT: &str = "VODKA runs on NVIDIA GeForce RTX and AMD Radeon (v0.7.0+, \
         experimental) cards only: Intel Arc cards are not supported. Use larp's Intel Arc build.";

    #[test]
    fn vodka_is_available_on_nvidia_and_amd_and_unavailable_on_intel_while_scanning_and_with_no_card() {
        let amd = [card("AMD Radeon RX 9070 XT", 16 << 30, true)];
        let settings = Settings::default();
        let found = availabilities(&settings, &amd, false);
        assert_eq!(
            found,
            [
                (Emulator::Larp, Ok(())),
                (Emulator::Vodka, Ok(())),
                (Emulator::Darner, Ok(())),
                (Emulator::LarpAmd, Ok(())),
                (Emulator::MiniXs, Ok(())),
            ]
        );
        let intel = [AdapterInfo {
            vendor_id: 0x8086,
            ..card("Intel Arc B580", 12 << 30, true)
        }];
        let found = availabilities(&settings, &intel, false);
        assert_eq!(found[0], (Emulator::Larp, Ok(())));
        assert_eq!(found[1], (Emulator::Vodka, Err(INTEL_TEXT.to_string())));
        assert!(found[2].1.is_err());
        assert_eq!(found[3], (Emulator::LarpAmd, Ok(())));
        assert!(found[4].1.is_err());
        // While the scan runs it says so, whatever the (empty) list holds.
        let found = availabilities(&settings, &[], true);
        assert_eq!(
            found[1],
            (Emulator::Vodka, Err("Detecting GPU…".to_string()))
        );
        assert_eq!(
            found[2],
            (Emulator::Darner, Err("Detecting GPU…".to_string()))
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
    fn vodka_is_available_on_an_nvidia_or_amd_card_and_unavailable_on_an_intel_card() {
        let nvidia = AdapterInfo {
            vendor_id: 0x10DE,
            luid: 2,
            ..card("NVIDIA GeForce RTX 4070", 12 << 30, true)
        };
        let intel = AdapterInfo {
            vendor_id: 0x8086,
            luid: 3,
            ..card("Intel Arc B580", 12 << 30, true)
        };
        let settings = Settings::default();
        let found = availabilities(&settings, std::slice::from_ref(&nvidia), false);
        assert_eq!(found[1], (Emulator::Vodka, Ok(())));
        // With both cards the one the settings choose decides.
        let both = [intel.clone(), nvidia.clone()];
        let on_nvidia = Settings {
            adapter: settings::Adapter::Luid(nvidia.luid),
            ..Settings::default()
        };
        assert_eq!(
            availability(Emulator::Vodka, &on_nvidia, &both, false),
            Ok(())
        );
        let on_intel = Settings {
            adapter: settings::Adapter::Luid(intel.luid),
            ..Settings::default()
        };
        assert_eq!(
            availability(Emulator::Vodka, &on_intel, &both, false),
            Err(INTEL_TEXT.to_string())
        );
    }

    #[test]
    fn an_active_vodka_is_switched_back_to_larp_when_it_becomes_unavailable() {
        let unavailable = [
            (Emulator::Larp, Ok(())),
            (Emulator::Vodka, Err(INTEL_TEXT.to_string())),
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
    fn the_vodka_tab_is_drawn_greyed_out_and_not_clickable_when_unavailable() {
        let ctx = egui::Context::default();
        let intel = [
            (Emulator::Larp, Ok(())),
            (Emulator::Vodka, Err(INTEL_TEXT.to_string())),
        ];
        let mut active = Emulator::Larp;
        let texts = run_bar(&ctx, &mut active, &intel, Vec::new());
        assert!(
            names(&texts).contains(&"VODKA"),
            "drawn: {:?}",
            names(&texts)
        );
        let events = click_on(&texts, "VODKA");
        run_bar(&ctx, &mut active, &intel, events);
        assert_eq!(active, Emulator::Larp, "a greyed-out tab is not clickable");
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

    #[test]
    fn hovering_the_greyed_out_tab_shows_the_reason() {
        let ctx = egui::Context::default();
        ctx.global_style_mut(|style| style.interaction.tooltip_delay = 0.0);
        let intel = [
            (Emulator::Larp, Ok(())),
            (Emulator::Vodka, Err(INTEL_TEXT.to_string())),
        ];
        let mut active = Emulator::Larp;
        let texts = run_bar(&ctx, &mut active, &intel, Vec::new());
        assert!(
            !names(&texts)
                .iter()
                .any(|t| t.contains("Intel Arc cards are not supported")),
            "no tooltip before the pointer is there: {:?}",
            names(&texts)
        );
        let (_, at, size) = texts
            .iter()
            .find(|(text, _, _)| text == "VODKA")
            .expect("the tab");
        let pos = *at + *size / 2.0;
        let mut shown = Vec::new();
        for frame in 0..4 {
            let events = if frame == 0 {
                vec![egui::Event::PointerMoved(pos)]
            } else {
                Vec::new()
            };
            shown = run_bar(&ctx, &mut active, &intel, events);
        }
        assert!(
            names(&shown).contains(&INTEL_TEXT),
            "the tooltip with the reason: {:?}",
            names(&shown)
        );
        assert_eq!(active, Emulator::Larp);
    }

    #[test]
    fn the_top_bar_draws_all_five_tabs_at_both_980px_and_720px_without_overlap() {
        let ctx = egui::Context::default();
        let mut active = Emulator::default();
        let all_ok: Vec<_> = Emulator::ALL.into_iter().map(|e| (e, Ok(()))).collect();
        for width in [980.0_f32, 720.0_f32] {
            let mut updater =
                SelfUpdater::new(std::path::PathBuf::from(r"D:\Tools\emu-launcher.exe"));
            let mut texts = Vec::new();
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 200.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    top_bar(
                        ui,
                        &mut active,
                        "NVIDIA GeForce RTX 4080 · 16 GB",
                        &mut updater,
                        &all_ok,
                    );
                },
            );
            out.textures_delta.clear();
            fn walk(s: &egui::epaint::Shape, out: &mut Vec<(String, egui::Pos2)>) {
                match s {
                    egui::epaint::Shape::Text(t) => out.push((t.galley.text().to_string(), t.pos)),
                    egui::epaint::Shape::Vec(v) => v.iter().for_each(|c| walk(c, out)),
                    _ => {}
                }
            }
            for c in &out.shapes {
                walk(&c.shape, &mut texts);
            }
            let drawn_labels: Vec<&str> = texts.iter().map(|(t, _)| t.as_str()).collect();
            for emu in Emulator::ALL {
                assert!(drawn_labels.contains(&emu.label()), "{width}: {drawn_labels:?}");
            }
            assert!(drawn_labels.contains(&"NVIDIA GeForce RTX 4080 · 16 GB"));
            let title_y = texts
                .iter()
                .find(|(t, _)| t == "emu launcher")
                .map(|(_, p)| p.y)
                .expect("title");
            let tab_y = texts
                .iter()
                .find(|(t, _)| t == "MiniXS")
                .map(|(_, p)| p.y)
                .expect("MiniXS tab");
            assert!(tab_y > title_y, "expected 2-row header tab strip at {width}px");
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn the_demo_vendor_switch_supports_nvidia_amd_and_intel_in_debug_builds() {
        assert_eq!(demo_vendor_from(None), None);
        assert_eq!(demo_vendor_from(Some("")), None);
        assert_eq!(demo_vendor_from(Some("amd")), Some(GpuVendor::Amd));
        assert_eq!(demo_vendor_from(Some("INTEL")), Some(GpuVendor::Intel));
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
            let intel = [AdapterInfo {
                vendor_id: 0x8086,
                ..card("Intel Arc B580", 12 << 30, true)
            }];
            assert!(availability(Emulator::Vodka, &Settings::default(), &intel, false).is_err());
        }
    }

    /// A release build has no switch at all: the function that reads it is
    /// not compiled, and the demo vendor is always none.
    #[cfg(not(debug_assertions))]
    #[test]
    fn a_release_build_has_no_demo_vendor_switch() {
        assert_eq!(demo_vendor(), None);
    }

    #[test]
    fn pre_rdna2_pascal_and_intel_arc_grey_out_unsupported_ports_while_keeping_larp() {
        let settings = Settings::default();

        // Pre-RDNA2 AMD (RX 5700 XT: sm66=true, mesh_shaders=false)
        let rx5700 = [AdapterInfo {
            mesh_shaders: false,
            ..card("AMD Radeon RX 5700 XT", 8 << 30, true)
        }];
        let found = availabilities(&settings, &rx5700, false);
        assert_eq!(found[0], (Emulator::Larp, Ok(())));
        for (emu, res) in &found[1..] {
            assert!(res.is_err(), "{emu:?} must be unavailable without mesh shaders");
        }

        // Pascal NVIDIA (GTX 1080: sm66=false, mesh_shaders=false)
        let gtx1080 = [AdapterInfo {
            vendor_id: 0x10DE,
            sm66: false,
            mesh_shaders: false,
            ..card("NVIDIA GeForce GTX 1080", 8 << 30, true)
        }];
        let found = availabilities(&settings, &gtx1080, false);
        assert_eq!(found[0], (Emulator::Larp, Ok(())));
        for (emu, res) in &found[1..] {
            assert!(res.is_err(), "{emu:?} must be unavailable without SM 6.6 / mesh shaders");
        }

        // Intel Arc B580 (sm66=true, mesh_shaders=true): larp + larp-amd enabled; VODKA/Darner/MiniXS greyed out
        let arc = [AdapterInfo {
            vendor_id: 0x8086,
            ..card("Intel Arc B580", 12 << 30, true)
        }];
        let found = availabilities(&settings, &arc, false);
        assert_eq!(found[0], (Emulator::Larp, Ok(())));
        assert!(found[1].1.is_err(), "VODKA unavailable on Intel Arc");
        assert!(found[2].1.is_err(), "Darner unavailable on Intel Arc");
        assert_eq!(found[3], (Emulator::LarpAmd, Ok(())));
        assert!(found[4].1.is_err(), "MiniXS unavailable on Intel Arc");
    }
}
