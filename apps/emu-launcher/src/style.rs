//! The look of the launcher, in one place: a dark slate palette, Segoe UI
//! (loaded from the Windows fonts folder, with a silent fallback to egui's own
//! fonts), the egui style that goes with them, and the few widgets every page
//! draws with: cards, chips, buttons, a segmented control, status rows,
//! banners and the big play button (an animated gradient).
//!
//! There is no theme: [`apply`] only picks dark mode and sets all of this.

use std::path::PathBuf;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId,
    Layout, Margin, Rect, RichText, Sense, Shape, Stroke, TextStyle, Ui, vec2,
};

// ---------------------------------------------------------------------------
// Palette.

/// The window.
pub const BG: Color32 = Color32::from_rgb(0x0E, 0x11, 0x17);
/// The top and bottom bars.
pub const BAR: Color32 = Color32::from_rgb(0x13, 0x17, 0x22);
/// Cards.
pub const CARD: Color32 = Color32::from_rgb(0x18, 0x1D, 0x29);
/// Raised and hovered things.
pub const RAISED: Color32 = Color32::from_rgb(0x1E, 0x24, 0x33);
/// A card's border on hover or focus.
pub const BORDER: Color32 = Color32::from_rgb(0x26, 0x2D, 0x3D);
/// Stronger borders (an open menu, a focused field).
pub const BORDER_STRONG: Color32 = Color32::from_rgb(0x32, 0x3A, 0x4D);
/// The thin lines between rows of one card.
pub const DIVIDER: Color32 = Color32::from_rgb(0x20, 0x26, 0x3A);
/// Ordinary text.
pub const TEXT: Color32 = Color32::from_rgb(0xE7, 0xEA, 0xF0);
/// Secondary text.
pub const MUTED: Color32 = Color32::from_rgb(0x8B, 0x93, 0xA7);
/// Faint text: disabled things, hints.
pub const FAINT: Color32 = Color32::from_rgb(0x5E, 0x66, 0x79);
/// The accent: the primary action and the active tab only.
pub const ACCENT: Color32 = Color32::from_rgb(0x5B, 0x8C, 0xFF);
/// The accent under the pointer.
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(0x7A, 0xA2, 0xFF);
/// The accent pressed.
pub const ACCENT_DOWN: Color32 = Color32::from_rgb(0x4A, 0x78, 0xE6);
/// The other two colours of the play button's gradient (with [`ACCENT`]).
pub const VIOLET: Color32 = Color32::from_rgb(0x8B, 0x5C, 0xF6);
pub const CYAN: Color32 = Color32::from_rgb(0x22, 0xD3, 0xEE);
/// Good, warning, bad.
pub const GOOD: Color32 = Color32::from_rgb(0x34, 0xD3, 0x99);
pub const WARN: Color32 = Color32::from_rgb(0xFB, 0xBF, 0x24);
pub const BAD: Color32 = Color32::from_rgb(0xF8, 0x71, 0x71);

/// Card corner radius, button and input radius.
pub const CARD_RADIUS: u8 = 12;
pub const WIDGET_RADIUS: u8 = 8;
/// Space between cards, a card's inner padding, the window margin.
pub const CARD_GAP: f32 = 20.0;
pub const CARD_PAD: i8 = 16;
pub const WINDOW_MARGIN: i8 = 16;
/// A row of a form is at least this tall; its label column this wide.
pub const ROW_HEIGHT: f32 = 32.0;
pub const LABEL_WIDTH: f32 = 120.0;

/// A muted green: found, up to date (the old name of [`GOOD`]).
pub const OK: Color32 = GOOD;

/// `color` at `alpha` (0..=255) over whatever is below.
pub fn with_alpha(color: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

/// The selection colour: the accent at about 18 %.
pub fn selection_fill() -> Color32 {
    with_alpha(ACCENT, 46)
}

// ---------------------------------------------------------------------------
// Fonts.

/// The family of the semibold face (headings, buttons).
pub const SEMIBOLD: &str = "semibold";
/// The family of the icon font.
pub const ICONS: &str = "icons";

/// What [`install_fonts`] left in a context (kept in the context, so a bare
/// context in a test is never asked for a family it does not have).
#[derive(Debug, Clone, Copy, Default)]
struct Installed {
    /// The design's families are registered (semibold, icons).
    ready: bool,
    /// An icon font loaded into the icon family.
    icons: bool,
}

fn installed(ctx: &egui::Context) -> Installed {
    ctx.data(|d| d.get_temp::<Installed>(egui::Id::unique("emu-launcher-fonts")))
        .unwrap_or_default()
}

/// The semibold font at `size`; the proportional one in a context that
/// never had the design's fonts installed.
pub fn semibold_font(ctx: &egui::Context, size: f32) -> FontId {
    if installed(ctx).ready {
        FontId::new(size, semibold_family())
    } else {
        FontId::proportional(size)
    }
}

/// The monospace font at `size`.
pub fn mono_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

/// The semibold family: Segoe UI Semibold where it is installed, else the
/// ordinary proportional fonts.
pub fn semibold_family() -> FontFamily {
    FontFamily::Name(SEMIBOLD.into())
}

/// The icon family: Segoe Fluent Icons or Segoe MDL2 Assets. It is always
/// registered; when no icon font loaded it is empty and [`icon`] draws
/// nothing.
pub fn icons_family() -> FontFamily {
    FontFamily::Name(ICONS.into())
}

/// Whether an icon font is loaded into `ctx`.
pub fn icons_available(ctx: &egui::Context) -> bool {
    installed(ctx).icons
}

/// `%WINDIR%\Fonts`.
fn fonts_dir() -> PathBuf {
    let windir = std::env::var_os("WINDIR")
        .or_else(|| std::env::var_os("SystemRoot"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    windir.join("Fonts")
}

/// Reads a font file from the Windows fonts folder; `None` when it is not
/// there (or not readable).
pub fn read_system_font(file: &str) -> Option<Vec<u8>> {
    std::fs::read(fonts_dir().join(file)).ok()
}

/// What [`font_definitions`] found.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FontReport {
    /// The file names that loaded, in the order they were asked for.
    pub loaded: Vec<&'static str>,
    /// An icon font loaded.
    pub icons: bool,
}

/// The font set: egui's defaults with Segoe UI first where `read` finds it.
/// Every file is optional: a missing one is skipped, and with none the
/// result is egui's own fonts (plus the empty icon and semibold families, so
/// that asking for them never panics).
///
/// - proportional: `SegUIVar.ttf`, else `segoeui.ttf`, then `seguisym.ttf`;
/// - semibold: `seguisb.ttf` in front of the proportional set;
/// - icons: `SegoeIcons.ttf` (Fluent, Windows 11), else `segmdl2.ttf` (MDL2);
/// - monospace: `CascadiaMono.ttf`, else `consola.ttf`.
pub fn font_definitions(read: &dyn Fn(&str) -> Option<Vec<u8>>) -> (FontDefinitions, FontReport) {
    let mut defs = FontDefinitions::default();
    let mut report = FontReport::default();
    let mut load = |defs: &mut FontDefinitions, file: &'static str| -> bool {
        match read(file) {
            Some(bytes) if !bytes.is_empty() => {
                defs.font_data.insert(
                    file.to_string(),
                    std::sync::Arc::new(FontData::from_owned(bytes)),
                );
                report.loaded.push(file);
                true
            }
            _ => false,
        }
    };

    let mut proportional: Vec<String> = Vec::new();
    for choice in [&["SegUIVar.ttf", "segoeui.ttf"][..]] {
        for file in choice {
            if load(&mut defs, file) {
                proportional.push(file.to_string());
                break;
            }
        }
    }
    if load(&mut defs, "seguisym.ttf") {
        proportional.push("seguisym.ttf".to_string());
    }
    let mut semibold: Vec<String> = Vec::new();
    if load(&mut defs, "seguisb.ttf") {
        semibold.push("seguisb.ttf".to_string());
    }
    let mut icons: Vec<String> = Vec::new();
    for file in ["SegoeIcons.ttf", "segmdl2.ttf"] {
        if load(&mut defs, file) {
            icons.push(file.to_string());
            report.icons = true;
            break;
        }
    }
    let mut mono: Vec<String> = Vec::new();
    for file in ["CascadiaMono.ttf", "consola.ttf"] {
        if load(&mut defs, file) {
            mono.push(file.to_string());
            break;
        }
    }

    let rest = defs
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mono_rest = defs
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();
    let proportional_all: Vec<String> = proportional.iter().cloned().chain(rest).collect();
    defs.families
        .insert(FontFamily::Proportional, proportional_all.clone());
    defs.families.insert(
        FontFamily::Monospace,
        mono.into_iter().chain(mono_rest).collect(),
    );
    defs.families.insert(
        semibold_family(),
        semibold.into_iter().chain(proportional_all).collect(),
    );
    defs.families.insert(icons_family(), icons);
    (defs, report)
}

/// Loads the fonts from `%WINDIR%\Fonts` into `ctx`.
pub fn install_fonts(ctx: &egui::Context) -> FontReport {
    let (defs, report) = font_definitions(&read_system_font);
    ctx.data_mut(|d| {
        d.insert_temp(
            egui::Id::unique("emu-launcher-fonts"),
            Installed {
                ready: true,
                icons: report.icons,
            },
        )
    });
    ctx.set_fonts(defs);
    report
}

// ---------------------------------------------------------------------------
// Style.

/// The text sizes of the design: body 14, small/muted 12.5, field labels 13,
/// card titles 15, page titles 20, LAUNCH 18.
pub mod size {
    pub const BODY: f32 = 14.0;
    pub const SMALL: f32 = 12.5;
    pub const FIELD: f32 = 13.0;
    pub const CARD_TITLE: f32 = 12.5;
    pub const SECTION: f32 = 15.0;
    pub const HERO: f32 = 20.0;
    pub const PLAY: f32 = 18.0;
    pub const MONO: f32 = 12.5;
}

/// The egui style of the design, from `base`.
pub fn build_style(mut style: egui::Style) -> egui::Style {
    let semibold = semibold_family();
    style.text_styles = [
        (
            TextStyle::Small,
            FontId::new(size::SMALL, FontFamily::Proportional),
        ),
        (
            TextStyle::Body,
            FontId::new(size::BODY, FontFamily::Proportional),
        ),
        (TextStyle::Button, FontId::new(size::BODY, semibold.clone())),
        (TextStyle::Heading, FontId::new(size::HERO, semibold)),
        (
            TextStyle::Monospace,
            FontId::new(size::MONO, FontFamily::Monospace),
        ),
    ]
    .into();

    let radius = CornerRadius::same(WIDGET_RADIUS);
    let v = &mut style.visuals;
    v.dark_mode = true;
    v.override_text_color = None;
    v.weak_text_color = Some(MUTED);
    v.hyperlink_color = ACCENT;
    v.warn_fg_color = WARN;
    v.error_fg_color = BAD;
    v.panel_fill = BG;
    v.window_fill = CARD;
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.window_corner_radius = CornerRadius::same(CARD_RADIUS);
    v.menu_corner_radius = CornerRadius::same(10);
    v.faint_bg_color = RAISED;
    v.extreme_bg_color = BG;
    v.text_edit_bg_color = None;
    v.window_shadow = egui::epaint::Shadow {
        offset: [0, 14],
        blur: 36,
        spread: 0,
        color: Color32::from_black_alpha(140),
    };
    v.popup_shadow = egui::epaint::Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(120),
    };
    v.selection.bg_fill = selection_fill();
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.slider_trailing_fill = true;
    v.indent_has_left_vline = false;

    let w = &mut v.widgets;
    w.noninteractive.bg_fill = CARD;
    w.noninteractive.weak_bg_fill = CARD;
    w.noninteractive.bg_stroke = Stroke::new(1.0, DIVIDER);
    w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    w.noninteractive.corner_radius = radius;

    w.inactive.bg_fill = RAISED;
    w.inactive.weak_bg_fill = RAISED;
    w.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x2A, 0x31, 0x45));
    w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    w.inactive.corner_radius = radius;

    w.hovered.bg_fill = Color32::from_rgb(0x28, 0x30, 0x44);
    w.hovered.weak_bg_fill = Color32::from_rgb(0x28, 0x30, 0x44);
    w.hovered.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
    w.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    w.hovered.corner_radius = radius;
    w.hovered.expansion = 0.0;

    w.active.bg_fill = Color32::from_rgb(0x22, 0x29, 0x3B);
    w.active.weak_bg_fill = Color32::from_rgb(0x22, 0x29, 0x3B);
    w.active.bg_stroke = Stroke::new(1.0, ACCENT);
    w.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    w.active.corner_radius = radius;
    w.active.expansion = 0.0;

    w.open.bg_fill = RAISED;
    w.open.weak_bg_fill = RAISED;
    w.open.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
    w.open.fg_stroke = Stroke::new(1.0, TEXT);
    w.open.corner_radius = radius;

    let s = &mut style.spacing;
    s.item_spacing = vec2(8.0, 8.0);
    s.window_margin = Margin::same(WINDOW_MARGIN);
    s.menu_margin = Margin::same(8);
    s.button_padding = vec2(14.0, 7.0);
    s.interact_size = vec2(40.0, ROW_HEIGHT);
    s.indent = 16.0;
    s.combo_width = 140.0;
    s.text_edit_width = 220.0;
    style
}

/// Dark mode only, the design's style and fonts.
pub fn apply(ctx: &egui::Context) {
    install_fonts(ctx);
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.all_styles_mut(|style| {
        *style = build_style(std::mem::take(style));
    });
}

// ---------------------------------------------------------------------------
// Colours as the pages ask for them.

/// Ordinary text.
pub fn text(ui: &Ui) -> Color32 {
    ui.visuals().text_color()
}

/// Secondary text.
pub fn muted(ui: &Ui) -> Color32 {
    ui.visuals().weak_text_color()
}

/// Something to notice but not a failure.
pub fn warn(ui: &Ui) -> Color32 {
    ui.visuals().warn_fg_color
}

/// A failure.
pub fn error(ui: &Ui) -> Color32 {
    ui.visuals().error_fg_color
}

/// Highlights: a value changed from its default, an update waiting.
pub fn accent(ui: &Ui) -> Color32 {
    ui.visuals().hyperlink_color
}

/// How a line of text is coloured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Normal,
    Muted,
    Good,
    Accent,
    Warn,
    Bad,
}

impl Tone {
    pub fn color(self, ui: &Ui) -> Color32 {
        match self {
            Tone::Normal => text(ui),
            Tone::Muted => muted(ui),
            Tone::Good => GOOD,
            Tone::Accent => accent(ui),
            Tone::Warn => warn(ui),
            Tone::Bad => error(ui),
        }
    }

    /// The tone's colour without a `Ui` (the palette's, not the visuals').
    pub fn palette(self) -> Color32 {
        match self {
            Tone::Normal => TEXT,
            Tone::Muted => MUTED,
            Tone::Good => GOOD,
            Tone::Accent => ACCENT,
            Tone::Warn => WARN,
            Tone::Bad => BAD,
        }
    }
}

// ---------------------------------------------------------------------------
// Text.

/// A semibold run of text.
pub fn semibold(ui: &Ui, text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text.into()).font(semibold_font(ui.ctx(), size))
}

/// The page or hero title: 20 semibold.
pub fn hero_title(ui: &Ui, text: impl Into<String>) -> RichText {
    semibold(ui, text, size::HERO)
}

/// A form label: 13, muted.
pub fn field_label(text: impl Into<String>) -> RichText {
    RichText::new(text.into()).size(size::FIELD).color(MUTED)
}

/// Small muted text: 12.5.
pub fn small_text(text: impl Into<String>, tone: Tone) -> RichText {
    RichText::new(text.into())
        .size(size::SMALL)
        .color(tone.palette())
}

/// A wrapped small line in `tone`.
pub fn note(ui: &mut Ui, text: impl Into<String>, tone: Tone) {
    ui.add(egui::Label::new(small_text(text, tone)).wrap());
}

/// A path or a flag name: the monospace face.
pub fn mono(text: impl Into<String>, color: Color32) -> RichText {
    RichText::new(text.into())
        .font(mono_font(size::MONO))
        .color(color)
}

// ---------------------------------------------------------------------------
// Icons.

/// Codepoints of Segoe MDL2 Assets / Segoe Fluent Icons.
pub mod glyph {
    pub const PLAY: char = '\u{E768}';
    pub const FOLDER: char = '\u{E8B7}';
    pub const FOLDER_OPEN: char = '\u{E838}';
    pub const SETTINGS: char = '\u{E713}';
    pub const REFRESH: char = '\u{E72C}';
    pub const DOWNLOAD: char = '\u{E896}';
    pub const WARNING: char = '\u{E7BA}';
    pub const CHECK: char = '\u{E73E}';
    pub const INFO: char = '\u{E946}';
    pub const SEARCH: char = '\u{E721}';
    /// A monitor (the GPU chip).
    pub const DISPLAY: char = '\u{E7F4}';
}

/// Whether the loaded icon font has `glyph`.
fn has_icon(ctx: &egui::Context, glyph: char) -> bool {
    icons_available(ctx)
        && ctx.fonts_mut(|fonts| fonts.has_glyph(&FontId::new(16.0, icons_family()), glyph))
}

/// The icon as text, when an icon font with the glyph is loaded.
pub fn icon_text(ctx: &egui::Context, glyph: char, size: f32, color: Color32) -> Option<RichText> {
    has_icon(ctx, glyph).then(|| {
        RichText::new(glyph.to_string())
            .font(FontId::new(size, icons_family()))
            .color(color)
    })
}

/// Draws an icon (16 px, muted); nothing at all when there is no icon font.
pub fn icon(ui: &mut Ui, glyph: char) -> Option<egui::Response> {
    icon_colored(ui, glyph, 16.0, MUTED)
}

/// Draws an icon of `size` in `color`; nothing when there is no icon font.
pub fn icon_colored(ui: &mut Ui, glyph: char, size: f32, color: Color32) -> Option<egui::Response> {
    let text = icon_text(ui.ctx(), glyph, size, color)?;
    Some(ui.add(egui::Label::new(text).selectable(false)))
}

// ---------------------------------------------------------------------------
// Cards.

/// The card's own frame: a soft fill, no visible border until the pointer is
/// over it (the 1 px border is always laid out, transparent, so nothing
/// shifts).
fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(CARD)
        .corner_radius(CornerRadius::same(CARD_RADIUS))
        .inner_margin(Margin::same(CARD_PAD))
        .stroke(Stroke::new(1.0, Color32::TRANSPARENT))
}

/// A card title: small, muted, letter-spaced capitals.
fn card_title(ui: &mut Ui, title: &str) {
    ui.add(
        egui::Label::new(
            semibold(ui, title.to_uppercase(), size::CARD_TITLE)
                .color(MUTED)
                .extra_letter_spacing(0.9),
        )
        .selectable(false),
    );
    ui.add_space(2.0);
}

/// A card with a small muted title. Cards are soft fills; a thin border shows
/// while the pointer is over one. Rows inside are separated with [`divider`].
pub fn card<R>(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui) -> R) -> egui::InnerResponse<R> {
    card_inner(ui, Some(title), add)
}

/// A card without a title.
pub fn card_untitled<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> egui::InnerResponse<R> {
    card_inner(ui, None, add)
}

fn card_inner<R>(
    ui: &mut Ui,
    title: Option<&str>,
    add: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    let mut prepared = card_frame().begin(ui);
    let width = prepared.content_ui.available_width();
    prepared.content_ui.set_min_width(width);
    if let Some(title) = title {
        card_title(&mut prepared.content_ui, title);
    }
    let inner = add(&mut prepared.content_ui);
    let reach = prepared.content_ui.min_rect().expand(f32::from(CARD_PAD));
    if ui.rect_contains_pointer(reach) {
        prepared.frame.stroke = Stroke::new(1.0, BORDER);
    }
    let response = prepared.end(ui);
    ui.add_space(CARD_GAP - ui.spacing().item_spacing.y);
    egui::InnerResponse::new(inner, response)
}

/// A titled section inside a card: a semibold line and the content under it,
/// with no frame of its own (cards are not nested).
pub fn section<R>(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.add(egui::Label::new(semibold(ui, title, size::SECTION).color(TEXT)).selectable(false));
    add(ui)
}

/// A group of rows: a card without a title (the old name for it).
pub fn group<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> egui::InnerResponse<R> {
    card_untitled(ui, add)
}

/// A thin line between the rows of a card.
pub fn divider(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, DIVIDER);
}

/// What a collapsible card reports.
#[derive(Debug, Clone, Copy)]
pub struct Collapsed {
    /// 0 closed .. 1 open (animating in between).
    pub openness: f32,
}

/// A card whose header (a chevron, the small title and, on the right, an
/// optional `meta` text such as a count, with its colour) opens and closes its body. `forced`
/// opens or closes it from outside (a filter); `None` leaves it to the user.
pub fn collapsing_card<R>(
    ui: &mut Ui,
    id_salt: impl egui::AsIdSalt,
    title: &str,
    meta: Option<(&str, Color32)>,
    default_open: bool,
    forced: Option<bool>,
    add: impl FnOnce(&mut Ui) -> R,
) -> Collapsed {
    let id = ui.make_persistent_id(id_salt);
    let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
        ui.ctx(),
        id,
        default_open,
    );
    if let Some(open) = forced
        && state.is_open() != open
    {
        state.set_open(open);
    }
    let mut prepared = card_frame().begin(ui);
    let width = prepared.content_ui.available_width();
    prepared.content_ui.set_min_width(width);
    {
        let cui = &mut prepared.content_ui;
        let openness = state.openness(cui.ctx());
        let (rect, response) =
            cui.allocate_exact_size(vec2(cui.available_width(), 24.0), Sense::click());
        if response.clicked() {
            state.toggle(cui);
        }
        let color = if response.hovered() { TEXT } else { MUTED };
        // The chevron, turning as it opens.
        let c = rect.left_center() + vec2(7.0, 0.0);
        let turn = openness * std::f32::consts::FRAC_PI_2;
        let point = |x: f32, y: f32| {
            // (x, y) rotated by `turn` about the centre; closed points right.
            let (sin, cos) = turn.sin_cos();
            c + vec2(x * cos - y * sin, x * sin + y * cos)
        };
        cui.painter().add(Shape::line(
            vec![point(-2.5, -4.0), point(2.5, 0.0), point(-2.5, 4.0)],
            Stroke::new(1.6, color),
        ));
        cui.painter().text(
            rect.left_center() + vec2(24.0, 0.0),
            Align2::LEFT_CENTER,
            title.to_uppercase(),
            semibold_font(cui.ctx(), size::CARD_TITLE),
            color,
        );
        // The letter spacing of the plain card titles is not available to
        // `painter.text`; the header keeps the capitals and the weight.
        if let Some((meta, meta_color)) = meta {
            cui.painter().text(
                rect.right_center(),
                Align2::RIGHT_CENTER,
                meta,
                FontId::new(size::SMALL, FontFamily::Proportional),
                meta_color,
            );
        }
        if state.openness(cui.ctx()) > 0.0 {
            cui.add_space(4.0);
        }
        state.show_body_unindented(cui, |ui| add(ui));
    }
    let openness = state.openness(prepared.content_ui.ctx());
    state.store(prepared.content_ui.ctx());
    let reach = prepared.content_ui.min_rect().expand(f32::from(CARD_PAD));
    if ui.rect_contains_pointer(reach) {
        prepared.frame.stroke = Stroke::new(1.0, BORDER);
    }
    prepared.end(ui);
    ui.add_space(CARD_GAP - ui.spacing().item_spacing.y);
    Collapsed { openness }
}

// ---------------------------------------------------------------------------
// Rows.

/// A form row: the muted label in a fixed column, then the control, at least
/// [`ROW_HEIGHT`] tall. The row is lit while the pointer is over it.
pub fn row<R>(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    hover_row(ui, |ui| {
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                vec2(LABEL_WIDTH, ROW_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    // The column keeps its width whatever the label says.
                    ui.set_min_size(vec2(LABEL_WIDTH, ROW_HEIGHT));
                    ui.add(egui::Label::new(field_label(label)).truncate());
                },
            );
            add(ui)
        })
        .inner
    })
}

/// A row that lights up under the pointer (#1E2433), a little wider than its
/// content so the light reaches into the card's padding.
pub fn hover_row<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let slot = ui.painter().add(Shape::Noop);
    let out = ui.scope(|ui| {
        ui.set_min_width(ui.available_width());
        add(ui)
    });
    let rect = out.response.rect.expand2(vec2(10.0, 3.0));
    if ui.rect_contains_pointer(out.response.rect) && ui.is_enabled() {
        ui.painter().set(
            slot,
            Shape::rect_filled(
                rect,
                CornerRadius::same(WIDGET_RADIUS),
                with_alpha(RAISED, 150),
            ),
        );
    }
    out.inner
}

/// A dot and a line of text: a check's result, a status. `detail` follows,
/// muted.
pub fn status_row(ui: &mut Ui, tone: Tone, label: &str, detail: Option<&str>) {
    ui.horizontal(|ui| {
        dot(ui, tone.palette());
        let text = RichText::new(label).size(size::BODY).color(match tone {
            Tone::Good | Tone::Normal | Tone::Muted | Tone::Accent => TEXT,
            Tone::Warn | Tone::Bad => tone.palette(),
        });
        ui.add(egui::Label::new(text).wrap());
        if let Some(detail) = detail {
            ui.add(egui::Label::new(small_text(detail, Tone::Muted)).wrap());
        }
    });
}

/// A small round dot, vertically centred on the line.
pub fn dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(10.0, 16.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.0, color);
}

// ---------------------------------------------------------------------------
// Chips, pills.

/// A fully rounded chip in `tone`, with an optional icon in front.
pub fn chip_with(ui: &mut Ui, glyph: Option<char>, text: &str, tone: Tone) -> egui::Response {
    let color = match tone {
        Tone::Normal => TEXT,
        other => other.palette(),
    };
    let fill = match tone {
        Tone::Normal | Tone::Muted => RAISED,
        other => with_alpha(other.palette(), 30),
    };
    let font = FontId::new(size::SMALL, FontFamily::Proportional);
    let text_galley = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let icon_galley = glyph
        .filter(|glyph| has_icon(ui.ctx(), *glyph))
        .map(|glyph| {
            ui.painter()
                .layout_no_wrap(glyph.to_string(), FontId::new(13.0, icons_family()), color)
        });
    let pad_x = 10.0;
    let icon_w = icon_galley.as_ref().map_or(0.0, |g| g.size().x + 6.0);
    let size = vec2(text_galley.size().x + icon_w + 2.0 * pad_x, 24.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(12), fill);
    let mut x = rect.left() + pad_x;
    if let Some(galley) = icon_galley {
        let pos = egui::pos2(x, rect.center().y - galley.size().y / 2.0);
        x += galley.size().x + 6.0;
        ui.painter().galley(pos, galley, color);
    }
    let pos = egui::pos2(x, rect.center().y - text_galley.size().y / 2.0);
    ui.painter().galley(pos, text_galley, color);
    response
}

/// A fully rounded chip in `tone`.
pub fn chip(ui: &mut Ui, text: &str, tone: Tone) -> egui::Response {
    chip_with(ui, None, text, tone)
}

/// A tab as a pill: the active one has the accent fill.
pub fn pill(ui: &mut Ui, text: &str, active: bool) -> egui::Response {
    let font = semibold_font(ui.ctx(), size::BODY);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, TEXT);
    let size = vec2(galley.size().x + 28.0, 30.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let (fill, color) = if active {
        (ACCENT, Color32::WHITE)
    } else if response.hovered() {
        (RAISED, TEXT)
    } else {
        (Color32::TRANSPARENT, MUTED)
    };
    ui.painter().rect_filled(rect, CornerRadius::same(15), fill);
    let galley =
        ui.painter()
            .layout_no_wrap(text.to_string(), semibold_font(ui.ctx(), size::BODY), color);
    let pos = egui::pos2(
        rect.center().x - galley.size().x / 2.0,
        rect.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(pos, galley, color);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A tab that cannot be used now, drawn like [`pill`] but in the faint colour:
/// no fill under the pointer, no pointing hand, and it never reports a click.
/// `reason` shows on hover. (It senses hover only: a disabled `Ui` would fade
/// the faint text further.)
pub fn pill_disabled(ui: &mut Ui, text: &str, reason: &str) -> egui::Response {
    let galley =
        ui.painter()
            .layout_no_wrap(text.to_string(), semibold_font(ui.ctx(), size::BODY), FAINT);
    let size = vec2(galley.size().x + 28.0, 30.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let pos = egui::pos2(
        rect.center().x - galley.size().x / 2.0,
        rect.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(pos, galley, FAINT);
    response.on_hover_text(reason)
}

/// Top-only corner radius for flush desktop port tabs.
fn tab_top_radius(radius: u8) -> CornerRadius {
    CornerRadius {
        nw: radius,
        ne: radius,
        sw: 0,
        se: 0,
    }
}

/// A desktop top-bar port tab sitting flush on the top panel's bottom border.
/// Active tabs merge into [`BG`] with a top accent indicator and open bottom.
pub fn tab(ui: &mut Ui, text: &str, active: bool) -> egui::Response {
    let font = semibold_font(ui.ctx(), size::BODY);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font.clone(), TEXT);
    let size = vec2(galley.size().x + 32.0, 34.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let top_radius = tab_top_radius(7);
    let color = if active {
        ui.painter().rect_filled(rect, top_radius, BG);
        ui.painter()
            .rect_stroke(rect, top_radius, Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);
        // Open the bottom edge cleanly over the header baseline into `BG`.
        let open_bottom = Rect::from_min_max(
            egui::pos2(rect.left() + 1.0, rect.bottom() - 2.0),
            egui::pos2(rect.right() - 1.0, rect.bottom() + 1.0),
        );
        ui.painter().rect_filled(open_bottom, CornerRadius::ZERO, BG);
        let accent_bar = Rect::from_min_max(
            egui::pos2(rect.left() + 5.0, rect.top() + 1.0),
            egui::pos2(rect.right() - 5.0, rect.top() + 3.5),
        );
        ui.painter()
            .rect_filled(accent_bar, CornerRadius::same(1), ACCENT);
        Color32::WHITE
    } else if response.hovered() {
        ui.painter()
            .rect_filled(rect, top_radius, with_alpha(RAISED, 120));
        TEXT
    } else {
        MUTED
    };
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let pos = egui::pos2(
        rect.center().x - galley.size().x / 2.0,
        rect.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(pos, galley, color);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// An unavailable desktop port tab: same flat-bottom footprint as [`tab`], in
/// faint text, never clickable, showing `reason` on hover.
pub fn tab_disabled(ui: &mut Ui, text: &str, reason: &str) -> egui::Response {
    let font = semibold_font(ui.ctx(), size::BODY);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, FAINT);
    let size = vec2(galley.size().x + 32.0, 34.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let pos = egui::pos2(
        rect.center().x - galley.size().x / 2.0,
        rect.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(pos, galley, FAINT);
    response.on_hover_text(reason)
}

// ---------------------------------------------------------------------------
// Buttons.

/// How a button looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    /// The accent fill: the one main action of a card or page.
    Primary,
    /// A flat button with a subtle fill.
    Secondary,
    /// Secondary, with a red label.
    Danger,
}

/// A button of `kind`; `min` is the least size, `compact` a 28 px tall one,
/// `glyph` an icon in front of the label (drawn only when an icon font is
/// loaded).
pub fn button(
    ui: &mut Ui,
    kind: ButtonKind,
    text: &str,
    min: egui::Vec2,
    compact: bool,
    glyph: Option<char>,
) -> egui::Response {
    let enabled = ui.is_enabled();
    let font_size = if compact { size::FIELD } else { size::BODY };
    let font = semibold_font(ui.ctx(), font_size);
    let label_galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font.clone(), TEXT);
    let has_glyph = glyph.is_some_and(|glyph| has_icon(ui.ctx(), glyph));
    let icon_w = if has_glyph { font_size + 6.0 } else { 0.0 };
    let pad_x = if compact { 12.0 } else { 16.0 };
    let height: f32 = if compact { 28.0 } else { 34.0 };
    let size = vec2(
        (label_galley.size().x + icon_w + 2.0 * pad_x).max(min.x),
        height.max(min.y),
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let down = response.is_pointer_button_down_on();
    let hover = response.hovered();
    let (fill, color) = match (kind, enabled) {
        (_, false) => (RAISED, MUTED),
        (ButtonKind::Primary, true) => (
            if down {
                ACCENT_DOWN
            } else if hover {
                ACCENT_HOVER
            } else {
                ACCENT
            },
            Color32::WHITE,
        ),
        (ButtonKind::Secondary, true) => (
            if down {
                Color32::from_rgb(0x22, 0x29, 0x3B)
            } else if hover {
                Color32::from_rgb(0x28, 0x30, 0x44)
            } else {
                RAISED
            },
            TEXT,
        ),
        (ButtonKind::Danger, true) => (
            if down || hover {
                with_alpha(BAD, 46)
            } else {
                RAISED
            },
            BAD,
        ),
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(WIDGET_RADIUS), fill);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let total = galley.size().x + icon_w;
    let mut x = rect.center().x - total / 2.0;
    if has_glyph && let Some(glyph) = glyph {
        let icon_galley = ui.painter().layout_no_wrap(
            glyph.to_string(),
            FontId::new(font_size + 1.0, icons_family()),
            color,
        );
        let pos = egui::pos2(x, rect.center().y - icon_galley.size().y / 2.0);
        ui.painter().galley(pos, icon_galley, color);
        x += font_size + 6.0;
    }
    let pos = egui::pos2(x, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(pos, galley, color);
    if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// The accent button.
pub fn primary_button(ui: &mut Ui, text: &str) -> egui::Response {
    button(ui, ButtonKind::Primary, text, vec2(0.0, 0.0), false, None)
}

/// A flat button with a subtle fill.
pub fn secondary_button(ui: &mut Ui, text: &str) -> egui::Response {
    button(ui, ButtonKind::Secondary, text, vec2(0.0, 0.0), false, None)
}

/// A secondary button with a red label.
pub fn danger_button(ui: &mut Ui, text: &str) -> egui::Response {
    button(ui, ButtonKind::Danger, text, vec2(0.0, 0.0), false, None)
}

/// A compact (28 px) secondary button, for rows.
pub fn small_button(ui: &mut Ui, text: &str) -> egui::Response {
    button(ui, ButtonKind::Secondary, text, vec2(0.0, 0.0), true, None)
}

/// A secondary button with an icon in front.
pub fn icon_button(ui: &mut Ui, glyph: char, text: &str) -> egui::Response {
    button(
        ui,
        ButtonKind::Secondary,
        text,
        vec2(0.0, 0.0),
        false,
        Some(glyph),
    )
}

// ---------------------------------------------------------------------------
// The play button's gradient.

/// The stops of the play button's gradient (position, colour). The last is the
/// first again, so the gradient repeats without a seam.
pub const GRADIENT_STOPS: [(f32, Color32); 4] =
    [(0.0, ACCENT), (0.33, VIOLET), (0.66, CYAN), (1.0, ACCENT)];

/// The gradient's colour at `t`, which wraps around (`0.0` and `1.0` are the
/// same): a straight blend between the two stops around it.
pub fn gradient_at(t: f32) -> Color32 {
    let t = t.rem_euclid(1.0);
    for pair in GRADIENT_STOPS.windows(2) {
        let ((from_at, from), (to_at, to)) = (pair[0], pair[1]);
        if t <= to_at {
            let along = ((t - from_at) / (to_at - from_at)).clamp(0.0, 1.0);
            return from.lerp_to_gamma(to, along);
        }
    }
    GRADIENT_STOPS[3].1
}

/// How many texels the gradient's texture has: one loop, and a few hundred
/// are plenty for a button.
const GRADIENT_TEXELS: usize = 512;
/// How much of the loop one button shows.
const GRADIENT_SPAN: f32 = 0.6;
/// Seconds per loop at rest and under the pointer.
const LOOP_SECONDS: f32 = 6.0;
const LOOP_SECONDS_HOVER: f32 = 3.0;
/// How often an animating button asks for a new frame (about 30 a second).
const FRAME_GAP: std::time::Duration = std::time::Duration::from_millis(33);

/// The gradient as a 512 x 1 texture that repeats, made once per context.
fn gradient_texture(ctx: &egui::Context) -> egui::TextureId {
    let key = egui::Id::unique("play-gradient-texture");
    if let Some(handle) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(key)) {
        return handle.id();
    }
    let pixels: Vec<Color32> = (0..GRADIENT_TEXELS)
        .map(|i| gradient_at((i as f32 + 0.5) / GRADIENT_TEXELS as f32))
        .collect();
    let image = egui::ColorImage::new([GRADIENT_TEXELS, 1], pixels);
    let handle = ctx.load_texture(
        "play-gradient",
        image,
        egui::TextureOptions {
            magnification: egui::TextureFilter::Linear,
            minification: egui::TextureFilter::Linear,
            wrap_mode: egui::TextureWrapMode::Repeat,
            mipmap_mode: None,
        },
    );
    let id = handle.id();
    ctx.data_mut(|d| d.insert_temp(key, handle));
    id
}

/// Whether the play button may animate (and so ask for frames): only while
/// the window is focused and not minimised and no larp of this install runs.
/// Anything else draws it still and asks for nothing.
pub fn play_animates(focused: Option<bool>, minimized: Option<bool>, larp_running: bool) -> bool {
    focused == Some(true) && minimized != Some(true) && !larp_running
}

/// The gradient's phase (0..1) after `dt` seconds: one loop per
/// [`LOOP_SECONDS`], twice as fast under the pointer.
pub fn next_phase(phase: f32, dt: f32, hovered: bool) -> f32 {
    let seconds = if hovered {
        LOOP_SECONDS_HOVER
    } else {
        LOOP_SECONDS
    };
    (phase + dt / seconds).rem_euclid(1.0)
}

/// The big LAUNCH button, `size` large, filled with a gradient that glides
/// sideways while `animate` (see [`play_animates`]) and glows softly under it.
/// Disabled it is flat and shows `reason` on hover; only an enabled one can
/// be clicked.
pub fn play_button(
    ui: &mut Ui,
    label: &str,
    size: egui::Vec2,
    enabled: bool,
    reason: Option<&str>,
    animate: bool,
) -> egui::Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let down = enabled && response.is_pointer_button_down_on();
    let hover = enabled && response.hovered();
    let radius = CornerRadius::same(10);
    let color = if enabled { Color32::WHITE } else { MUTED };
    if enabled {
        // The phase carries over frames, and stands still when not animating.
        let key = egui::Id::unique("play-gradient-phase");
        let mut phase = ui.ctx().data(|d| d.get_temp::<f32>(key)).unwrap_or(0.0);
        if animate {
            let dt = ui.ctx().input(|i| i.stable_dt).min(0.1);
            phase = next_phase(phase, dt, hover);
            ui.ctx().data_mut(|d| d.insert_temp(key, phase));
            ui.ctx().request_repaint_after(FRAME_GAP);
        }
        let painter = ui.painter().with_clip_rect(rect.expand(40.0));
        painter.add(
            egui::epaint::Shadow {
                offset: [0, 4],
                blur: 18,
                spread: 0,
                color: with_alpha(VIOLET, if hover { 80 } else { 55 }),
            }
            .as_shape(rect, radius),
        );
        let uv = Rect::from_min_max(
            egui::pos2(phase, 0.0),
            egui::pos2(phase + GRADIENT_SPAN, 1.0),
        );
        painter.add(
            egui::epaint::RectShape::filled(rect, radius, Color32::WHITE)
                .with_texture(gradient_texture(ui.ctx()), uv),
        );
        if down {
            painter.rect_filled(rect, radius, Color32::from_black_alpha(30));
        } else if hover {
            painter.rect_filled(rect, radius, Color32::from_white_alpha(14));
        }
    } else {
        ui.painter().rect(
            rect,
            radius,
            RAISED,
            Stroke::new(1.0, BORDER),
            egui::StrokeKind::Inside,
        );
    }
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        semibold_font(ui.ctx(), self::size::PLAY),
        color,
    );
    let icon_galley = (enabled && has_icon(ui.ctx(), glyph::PLAY)).then(|| {
        ui.painter().layout_no_wrap(
            glyph::PLAY.to_string(),
            FontId::new(self::size::PLAY - 2.0, icons_family()),
            color,
        )
    });
    let icon_w = icon_galley.as_ref().map_or(0.0, |g| g.size().x + 10.0);
    let mut x = rect.center().x - (galley.size().x + icon_w) / 2.0;
    // On the gradient the label gets a soft dark shadow (white on the cyan
    // stop alone reads poorly): drawn first, a pixel lower, then the label.
    let shadow = Color32::from_black_alpha(110);
    let shadow_offset = vec2(0.0, 1.0);
    if let Some(icon_galley) = icon_galley {
        let pos = egui::pos2(x, rect.center().y - icon_galley.size().y / 2.0);
        x += icon_galley.size().x + 10.0;
        if enabled {
            ui.painter().galley_with_override_text_color(
                pos + shadow_offset,
                icon_galley.clone(),
                shadow,
            );
        }
        ui.painter().galley(pos, icon_galley, color);
    }
    let pos = egui::pos2(x, rect.center().y - galley.size().y / 2.0);
    if enabled {
        ui.painter()
            .galley_with_override_text_color(pos + shadow_offset, galley.clone(), shadow);
    }
    ui.painter().galley(pos, galley, color);
    let response = if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
    match (enabled, reason) {
        (false, Some(reason)) => response.on_hover_text(reason),
        _ => response,
    }
}

// ---------------------------------------------------------------------------
// Segmented control.

/// A row of options in a rounded track with a highlight that glides to the
/// chosen one. `id_salt` tells two controls apart; returns whether the choice
/// changed. This is the in-card form: the track is a shade darker than the
/// card.
pub fn segmented<T: Copy + PartialEq>(
    ui: &mut Ui,
    id_salt: impl egui::AsIdSalt,
    value: &mut T,
    options: &[(T, &str)],
) -> bool {
    segmented_impl(ui, id_salt, value, options, None, false)
}

/// The navigation form (sub-tabs): a full-width underline tab strip with a
/// gliding accent bar along the bottom divider. `flagged` marks one inactive
/// option (an update waits there) with accent text.
pub fn segmented_nav<T: Copy + PartialEq>(
    ui: &mut Ui,
    id_salt: impl egui::AsIdSalt,
    value: &mut T,
    options: &[(T, &str)],
    flagged: Option<T>,
) -> bool {
    let id = ui.make_persistent_id(id_salt);
    let flag = flagged.and_then(|flag| options.iter().position(|(v, _)| *v == flag));
    let height = 34.0;
    let pad = 14.0;
    let gap = 4.0;
    let font = semibold_font(ui.ctx(), size::BODY);
    let galleys: Vec<_> = options
        .iter()
        .map(|(_, label)| {
            ui.painter()
                .layout_no_wrap((*label).to_string(), font.clone(), TEXT)
        })
        .collect();
    let widths: Vec<f32> = galleys.iter().map(|g| g.size().x + 2.0 * pad).collect();
    let min_total = widths.iter().sum::<f32>() + gap * (widths.len().saturating_sub(1) as f32);
    let total = ui.available_width().max(min_total);
    let (rect, _) = ui.allocate_exact_size(vec2(total, height), Sense::hover());

    // 1px bottom hairline spanning the full tab strip.
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, DIVIDER),
    );

    let mut changed = false;
    let mut cells = Vec::with_capacity(widths.len());
    let mut x = rect.left();
    for (index, width) in widths.iter().enumerate() {
        let cell = Rect::from_min_size(
            egui::pos2(x, rect.top()),
            vec2(*width, height - 1.0),
        );
        x += width + gap;
        let response = ui.interact(cell, id.with(("nav", index)), Sense::click());
        if response.clicked() && *value != options[index].0 {
            *value = options[index].0;
            changed = true;
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        cells.push((cell, response.hovered()));
    }

    let selected = options.iter().position(|(v, _)| *v == *value);
    for (index, (cell, hovered)) in cells.iter().copied().enumerate() {
        let active = selected == Some(index);
        if !active && hovered {
            ui.painter()
                .rect_filled(cell, tab_top_radius(6), with_alpha(RAISED, 110));
        }
    }

    if let Some(selected) = selected {
        let target = cells[selected].0;
        let hx = ui
            .ctx()
            .animate_value_with_time(id.with("hx"), target.left(), 0.14);
        let hw = ui
            .ctx()
            .animate_value_with_time(id.with("hw"), target.width(), 0.14);
        let bar = Rect::from_min_max(
            egui::pos2(hx, rect.bottom() - 2.5),
            egui::pos2(hx + hw, rect.bottom()),
        );
        ui.painter()
            .rect_filled(bar, tab_top_radius(2), ACCENT);
        if (hx - target.left()).abs() > 0.5 || (hw - target.width()).abs() > 0.5 {
            ui.ctx().request_repaint();
        }
    }

    drop(galleys);
    for (index, (cell, hovered)) in cells.iter().copied().enumerate() {
        let active = selected == Some(index);
        let color = if active {
            Color32::WHITE
        } else if flag == Some(index) {
            ACCENT
        } else if hovered {
            TEXT
        } else {
            MUTED
        };
        let galley = ui
            .painter()
            .layout_no_wrap(options[index].1.to_string(), font.clone(), color);
        let pos = egui::pos2(
            cell.center().x - galley.size().x / 2.0,
            cell.center().y - galley.size().y / 2.0,
        );
        ui.painter().galley(pos, galley, color);
    }
    changed
}

fn segmented_impl<T: Copy + PartialEq>(
    ui: &mut Ui,
    id_salt: impl egui::AsIdSalt,
    value: &mut T,
    options: &[(T, &str)],
    flagged: Option<usize>,
    nav: bool,
) -> bool {
    let id = ui.make_persistent_id(id_salt);
    let height = if nav { 36.0 } else { 30.0 };
    let inset = 3.0;
    let pad = if nav { 20.0 } else { 14.0 };
    let font = semibold_font(ui.ctx(), if nav { size::BODY } else { size::FIELD });
    let galleys: Vec<_> = options
        .iter()
        .map(|(_, label)| {
            ui.painter()
                .layout_no_wrap((*label).to_string(), font.clone(), TEXT)
        })
        .collect();
    let widths: Vec<f32> = galleys.iter().map(|g| g.size().x + 2.0 * pad).collect();
    let total = widths.iter().sum::<f32>() + 2.0 * inset;
    let (rect, _) = ui.allocate_exact_size(vec2(total, height), Sense::hover());
    let track = if nav { CARD } else { BG };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(WIDGET_RADIUS + 2), track);
    let mut changed = false;
    let mut cells = Vec::new();
    let mut x = rect.left() + inset;
    for (index, width) in widths.iter().enumerate() {
        let cell = Rect::from_min_size(
            egui::pos2(x, rect.top() + inset),
            vec2(*width, height - 2.0 * inset),
        );
        x += width;
        let response = ui.interact(cell, id.with(("seg", index)), Sense::click());
        if response.clicked() && *value != options[index].0 {
            *value = options[index].0;
            changed = true;
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        cells.push((cell, response.hovered()));
    }
    let selected = options.iter().position(|(v, _)| *v == *value);
    if let Some(selected) = selected {
        let target = cells[selected].0;
        let hx = ui
            .ctx()
            .animate_value_with_time(id.with("hx"), target.left(), 0.14);
        let hw = ui
            .ctx()
            .animate_value_with_time(id.with("hw"), target.width(), 0.14);
        let highlight =
            Rect::from_min_size(egui::pos2(hx, target.top()), vec2(hw, target.height()));
        let fill = if nav {
            ACCENT
        } else {
            Color32::from_rgb(0x2B, 0x34, 0x4D)
        };
        ui.painter()
            .rect_filled(highlight, CornerRadius::same(WIDGET_RADIUS), fill);
        if highlight != target {
            ui.ctx().request_repaint();
        }
    }
    drop(galleys);
    for (index, (cell, hovered)) in cells.iter().copied().enumerate() {
        let active = selected == Some(index);
        let color = if active {
            if nav { Color32::WHITE } else { TEXT }
        } else if flagged == Some(index) {
            ACCENT
        } else if hovered {
            TEXT
        } else {
            MUTED
        };
        let galley = ui
            .painter()
            .layout_no_wrap(options[index].1.to_string(), font.clone(), color);
        let pos = egui::pos2(
            cell.center().x - galley.size().x / 2.0,
            cell.center().y - galley.size().y / 2.0,
        );
        ui.painter().galley(pos, galley, color);
    }
    changed
}

// ---------------------------------------------------------------------------
// Banners, search.

/// A note with a tone: a tinted rounded strip with a status dot (or icon),
/// the wrapped text and, optionally, a button on the right. Returns whether
/// the button was clicked.
pub fn banner(ui: &mut Ui, tone: Tone, text: &str, button_label: Option<&str>) -> bool {
    let color = tone.palette();
    let mut clicked = false;
    egui::Frame::new()
        .fill(with_alpha(color, 22))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let glyph = match tone {
                    Tone::Warn | Tone::Bad => glyph::WARNING,
                    _ => glyph::INFO,
                };
                if icon_colored(ui, glyph, 16.0, color).is_none() {
                    dot(ui, color);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(label) = button_label {
                        clicked = small_button(ui, label).clicked();
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(text).size(size::FIELD).color(
                                if tone == Tone::Accent || tone == Tone::Normal {
                                    TEXT
                                } else {
                                    color
                                },
                            ))
                            .wrap(),
                        );
                    });
                });
            });
        });
    clicked
}

/// A search field with the magnifier inside it. Returns the field's response.
pub fn search_field(ui: &mut Ui, text: &mut String, hint: &str) -> egui::Response {
    let has_icon = has_icon(ui.ctx(), glyph::SEARCH);
    let left = if has_icon { 34 } else { 12 };
    let response = ui.add(
        egui::TextEdit::singleline(text)
            .hint_text(RichText::new(hint).color(MUTED))
            .margin(Margin {
                left,
                right: 12,
                top: 7,
                bottom: 7,
            })
            .desired_width(ui.available_width()),
    );
    if has_icon {
        let galley = ui.painter().layout_no_wrap(
            glyph::SEARCH.to_string(),
            FontId::new(15.0, icons_family()),
            MUTED,
        );
        let pos = egui::pos2(
            response.rect.left() + 11.0,
            response.rect.center().y - galley.size().y / 2.0,
        );
        ui.painter().galley(pos, galley, MUTED);
    }
    response
}

// ---------------------------------------------------------------------------
// Pop-ups.

/// The width of a pop-up card.
pub const MODAL_WIDTH: f32 = 460.0;
const MODAL_PAD: i8 = 22;

/// A modal pop-up: a 460 px card over a dimmed window.
pub fn modal<T>(ctx: &egui::Context, id: egui::Id, add: impl FnOnce(&mut Ui) -> T) -> T {
    let frame = egui::Frame::new()
        .fill(CARD)
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::same(MODAL_PAD))
        .stroke(Stroke::new(1.0, BORDER))
        .shadow(egui::epaint::Shadow {
            offset: [0, 16],
            blur: 40,
            spread: 0,
            color: Color32::from_black_alpha(150),
        });
    egui::Modal::new(id)
        .frame(frame)
        .backdrop_color(Color32::from_black_alpha(150))
        .show(ctx, |ui| {
            ui.set_width(MODAL_WIDTH - 2.0 * f32::from(MODAL_PAD));
            add(ui)
        })
        .inner
}

/// A pop-up title: semibold 17.
pub fn modal_title(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(semibold(ui, text, 17.0).color(TEXT)).selectable(false));
    ui.add_space(2.0);
}

/// A line with an info icon in front (a dot when there is no icon font).
pub fn info_line(ui: &mut Ui, text: &str) {
    ui.horizontal_top(|ui| {
        if icon_colored(ui, glyph::INFO, 15.0, MUTED).is_none() {
            dot(ui, MUTED);
        }
        ui.add(egui::Label::new(small_text(text, Tone::Muted)).wrap());
    });
}

/// Buttons along the bottom of a pop-up, right aligned: add the primary one
/// first (it ends up rightmost), then the secondary ones.
pub fn modal_buttons<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.add_space(6.0);
    ui.with_layout(Layout::right_to_left(Align::Center), add)
        .inner
}

/// A path's text, in the monospace face, in one line; the whole path on hover.
pub fn path_text(ui: &mut Ui, shown: &str, full: &str, color: Color32) -> egui::Response {
    ui.add(egui::Label::new(mono(shown, color)).truncate())
        .on_hover_text(full)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// egui's default fonts lack some arrows and check marks (they draw as an
    /// empty box): the pages only use characters the fonts have.
    #[test]
    fn the_characters_the_pages_use_exist_in_the_default_fonts() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.label("x");
        });
        output.textures_delta.clear();
        for c in ['›', '·', '…', '—'] {
            let has = ctx.fonts_mut(|fonts| fonts.has_glyph(&egui::FontId::proportional(14.0), c));
            assert!(has, "{c} (U+{:04X}) has no glyph", c as u32);
        }
        // The ones that were tried and are missing: do not come back.
        for c in ['→', '✓', '✔'] {
            let has = ctx.fonts_mut(|fonts| fonts.has_glyph(&egui::FontId::proportional(14.0), c));
            assert!(!has, "{c} now has a glyph: it may be used again");
        }
    }

    /// With the Windows fonts loaded the same characters are there, and the
    /// body font is Segoe UI's. Skipped where the fonts are not installed.
    #[test]
    fn the_characters_exist_with_the_windows_fonts_loaded_too() {
        let (defs, report) = font_definitions(&read_system_font);
        if report.loaded.is_empty() {
            return;
        }
        let ctx = egui::Context::default();
        ctx.set_fonts(defs);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.label("x");
        });
        output.textures_delta.clear();
        for family in [FontFamily::Proportional, semibold_family()] {
            for c in ['›', '·', '…', '—'] {
                let has =
                    ctx.fonts_mut(|fonts| fonts.has_glyph(&FontId::new(14.0, family.clone()), c));
                assert!(has, "{c} has no glyph in {family}");
            }
        }
        if report.icons {
            for c in [
                glyph::PLAY,
                glyph::FOLDER,
                glyph::SETTINGS,
                glyph::REFRESH,
                glyph::DOWNLOAD,
                glyph::WARNING,
                glyph::CHECK,
                glyph::INFO,
                glyph::SEARCH,
            ] {
                let has =
                    ctx.fonts_mut(|fonts| fonts.has_glyph(&FontId::new(16.0, icons_family()), c));
                assert!(has, "icon U+{:04X} is missing from the icon font", c as u32);
            }
        }
    }

    #[test]
    fn missing_fonts_fall_back_silently_to_the_defaults() {
        let (defs, report) = font_definitions(&|_| None);
        assert!(report.loaded.is_empty());
        assert!(!report.icons);
        let plain = FontDefinitions::default();
        assert_eq!(
            defs.families[&FontFamily::Proportional],
            plain.families[&FontFamily::Proportional]
        );
        assert_eq!(
            defs.families[&FontFamily::Monospace],
            plain.families[&FontFamily::Monospace]
        );
        // The semibold family is the proportional one; the icon family is
        // empty (nothing is drawn with it).
        assert_eq!(
            defs.families[&semibold_family()],
            plain.families[&FontFamily::Proportional]
        );
        assert!(defs.families[&icons_family()].is_empty());
    }

    #[test]
    fn the_fonts_are_chosen_in_the_asked_order() {
        let have = [
            "segoeui.ttf",
            "seguisb.ttf",
            "seguisym.ttf",
            "segmdl2.ttf",
            "consola.ttf",
        ];
        let (defs, report) = font_definitions(&|file| have.contains(&file).then(|| vec![0u8; 8]));
        // Segoe UI Variable is absent: the plain Segoe UI is used; MDL2 for
        // icons; Consolas for monospace.
        assert_eq!(
            report.loaded,
            vec![
                "segoeui.ttf",
                "seguisym.ttf",
                "seguisb.ttf",
                "segmdl2.ttf",
                "consola.ttf"
            ]
        );
        assert!(report.icons);
        assert_eq!(
            &defs.families[&FontFamily::Proportional][..2],
            ["segoeui.ttf", "seguisym.ttf"]
        );
        assert_eq!(defs.families[&semibold_family()][0], "seguisb.ttf");
        assert_eq!(defs.families[&icons_family()], ["segmdl2.ttf"]);
        assert_eq!(defs.families[&FontFamily::Monospace][0], "consola.ttf");
        // Variable Segoe UI and Fluent icons win where both exist.
        let both = [
            "SegUIVar.ttf",
            "segoeui.ttf",
            "SegoeIcons.ttf",
            "segmdl2.ttf",
            "CascadiaMono.ttf",
            "consola.ttf",
        ];
        let (defs, _) = font_definitions(&|file| both.contains(&file).then(|| vec![0u8; 8]));
        assert_eq!(defs.families[&FontFamily::Proportional][0], "SegUIVar.ttf");
        assert_eq!(defs.families[&icons_family()], ["SegoeIcons.ttf"]);
        assert_eq!(defs.families[&FontFamily::Monospace][0], "CascadiaMono.ttf");
    }

    #[test]
    fn the_palette_and_sizes_are_the_designs() {
        assert_eq!(BG, Color32::from_rgb(0x0E, 0x11, 0x17));
        assert_eq!(BAR, Color32::from_rgb(0x13, 0x17, 0x22));
        assert_eq!(CARD, Color32::from_rgb(0x18, 0x1D, 0x29));
        assert_eq!(RAISED, Color32::from_rgb(0x1E, 0x24, 0x33));
        assert_eq!(ACCENT, Color32::from_rgb(0x5B, 0x8C, 0xFF));
        assert_eq!(VIOLET, Color32::from_rgb(0x8B, 0x5C, 0xF6));
        assert_eq!(CYAN, Color32::from_rgb(0x22, 0xD3, 0xEE));
        let style = build_style(egui::Style::default());
        let v = &style.visuals;
        assert_eq!(v.panel_fill, BG);
        assert_eq!(v.hyperlink_color, ACCENT);
        assert_eq!(v.weak_text_color(), MUTED);
        assert_eq!(v.text_color(), TEXT);
        assert_eq!(v.selection.bg_fill, selection_fill());
        assert_eq!(v.selection.bg_fill.a(), 46);
        assert_eq!(style.spacing.item_spacing, vec2(8.0, 8.0));
        assert_eq!(style.spacing.window_margin, Margin::same(16));
        assert!(style.spacing.interact_size.y >= 32.0);
        assert_eq!(style.text_styles[&TextStyle::Body].size, 14.0);
        assert_eq!(style.text_styles[&TextStyle::Small].size, 12.5);
        assert_eq!(style.text_styles[&TextStyle::Heading].size, 20.0);
        assert_eq!(
            style.text_styles[&TextStyle::Heading].family,
            semibold_family()
        );
    }

    #[test]
    fn the_styled_widgets_draw_their_texts() {
        let ctx = egui::Context::default();
        let mut mode = 0usize;
        let mut clicked = false;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            card(ui, "Game", |ui| {
                row(ui, "Display", |ui| {
                    segmented(ui, "d", &mut mode, &[(0, "Borderless"), (1, "Windowed")]);
                });
                divider(ui);
                status_row(ui, Tone::Good, "Found it", Some("(1)"));
                chip(ui, "v1.2.1 · AMD", Tone::Muted);
                clicked |= banner(ui, Tone::Warn, "careful", Some("OK"));
                play_button(
                    ui,
                    "LAUNCH",
                    vec2(220.0, 48.0),
                    false,
                    Some("why not"),
                    false,
                );
                primary_button(ui, "Go");
            });
        });
        output.textures_delta.clear();
        let mut texts = Vec::new();
        fn collect(shape: &Shape, out: &mut Vec<String>) {
            match shape {
                Shape::Text(text) => out.push(text.galley.text().to_string()),
                Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect(shape, out)),
                _ => {}
            }
        }
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut texts);
        }
        for want in [
            "GAME",
            "Display",
            "Borderless",
            "Windowed",
            "Found it",
            "v1.2.1 · AMD",
            "careful",
            "OK",
            "LAUNCH",
            "Go",
        ] {
            assert!(texts.iter().any(|t| t == want), "{want} in {texts:?}");
        }
        assert!(!clicked);
        assert_eq!(mode, 0);
    }

    #[test]
    fn a_disabled_play_button_is_not_clicked_and_carries_its_reason() {
        let ctx = egui::Context::default();
        let mut hover_text = None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let response = play_button(
                ui,
                "LAUNCH",
                vec2(220.0, 48.0),
                false,
                Some("Pick the game folder first"),
                true,
            );
            assert!(!response.clicked());
            assert!(!response.sense.interactive() || !response.sense.senses_click());
            hover_text = Some(response.id);
        });
        output.textures_delta.clear();
        assert!(hover_text.is_some());
    }

    #[test]
    fn the_gradient_loops_without_a_seam_and_hits_its_stops() {
        // The seam: the end of the loop is its start.
        assert_eq!(gradient_at(0.0), ACCENT);
        assert_eq!(gradient_at(1.0), gradient_at(0.0));
        assert_eq!(gradient_at(2.0), ACCENT, "it wraps");
        assert_eq!(gradient_at(-1.0), ACCENT);
        // Just either side of the seam is the same colour, nearly.
        let close = |a: Color32, b: Color32| {
            a.to_array()
                .iter()
                .zip(b.to_array())
                .all(|(x, y)| x.abs_diff(y) <= 3)
        };
        assert!(close(gradient_at(0.001), gradient_at(0.999)));
        // The stops.
        assert_eq!(gradient_at(0.33), VIOLET);
        assert_eq!(gradient_at(0.66), CYAN);
        assert_eq!(GRADIENT_STOPS[0].1, Color32::from_rgb(0x5B, 0x8C, 0xFF));
        assert_eq!(GRADIENT_STOPS[1].1, Color32::from_rgb(0x8B, 0x5C, 0xF6));
        assert_eq!(GRADIENT_STOPS[2].1, Color32::from_rgb(0x22, 0xD3, 0xEE));
        // Between two stops it is between their colours.
        let middle = gradient_at(0.165);
        assert_eq!(middle, ACCENT.lerp_to_gamma(VIOLET, 0.5));
        let (lo, hi) = (ACCENT.r().min(VIOLET.r()), ACCENT.r().max(VIOLET.r()));
        assert!((lo..=hi).contains(&middle.r()));
        assert_eq!(middle.a(), 255);
        // Every sample is opaque.
        for i in 0..=100 {
            assert_eq!(gradient_at(i as f32 / 100.0).a(), 255);
        }
    }

    #[test]
    fn the_phase_runs_one_loop_per_six_seconds_and_per_three_under_the_pointer() {
        let mut phase = 0.0;
        for _ in 0..60 {
            phase = next_phase(phase, 0.1, false);
        }
        assert!(phase < 0.001 || phase > 0.999, "{phase}");
        let half = next_phase(0.0, 3.0, false);
        assert!((half - 0.5).abs() < 1e-6, "{half}");
        let hovered = next_phase(0.0, 1.5, true);
        assert!((hovered - 0.5).abs() < 1e-6, "{hovered}");
        assert!((0.0..1.0).contains(&next_phase(0.9, 5.0, true)));
    }

    #[test]
    fn the_play_button_animates_only_in_front_and_while_larp_is_not_running() {
        assert!(play_animates(Some(true), Some(false), false));
        assert!(play_animates(Some(true), None, false));
        // Not focused, unknown focus, minimised, or larp running: still.
        assert!(!play_animates(Some(false), Some(false), false));
        assert!(!play_animates(None, None, false));
        assert!(!play_animates(Some(true), Some(true), false));
        assert!(!play_animates(Some(true), Some(false), true));
    }

    /// The frames a play button asks for: some while it animates, none
    /// otherwise (disabled, or told not to).
    #[test]
    fn the_play_button_asks_for_frames_only_while_animating() {
        let asked = |enabled: bool, animate: bool| -> bool {
            let ctx = egui::Context::default();
            let mut output = egui::FullOutput::default();
            for _ in 0..6 {
                output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    play_button(ui, "LAUNCH", vec2(220.0, 48.0), enabled, None, animate);
                });
                output.textures_delta.clear();
            }
            output
                .viewport_output
                .values()
                .any(|v| v.repaint_delay < std::time::Duration::from_secs(1))
        };
        assert!(asked(true, true));
        assert!(!asked(true, false));
        assert!(!asked(false, true));
    }

    #[test]
    fn tones_have_palette_colours() {
        assert_eq!(Tone::Good.palette(), GOOD);
        assert_eq!(Tone::Warn.palette(), WARN);
        assert_eq!(Tone::Bad.palette(), BAD);
        assert_eq!(Tone::Accent.palette(), ACCENT);
        assert_eq!(OK, GOOD);
    }

    #[test]
    fn icons_draw_nothing_when_no_icon_font_is_loaded() {
        let ctx = egui::Context::default();
        let mut drawn = None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            drawn = Some(icon(ui, glyph::PLAY).is_some());
        });
        output.textures_delta.clear();
        // A bare context has no icon font: nothing is drawn, never a tofu box.
        assert_eq!(drawn, Some(false));
    }

    /// The real set-up (fonts, style) with every widget drawn over a few
    /// frames: no family is missing, nothing panics.
    #[test]
    fn the_widgets_draw_with_the_real_style_applied() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut tab = 0usize;
        let mut open_state = true;
        for _ in 0..3 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                card(ui, "Graphics — card", |ui| {
                    row(ui, "Display", |ui| {
                        segmented(ui, "t", &mut tab, &[(0, "One"), (1, "Two")]);
                    });
                    divider(ui);
                    status_row(ui, Tone::Warn, "careful", Some("detail"));
                    chip_with(ui, Some(glyph::DISPLAY), "GPU", Tone::Muted);
                    pill(ui, "larp", true);
                    super::tab(ui, "larp", true);
                    tab_disabled(ui, "VODKA", "reason");
                    banner(ui, Tone::Bad, "broken", Some("Fix"));
                    button(
                        ui,
                        ButtonKind::Primary,
                        "Update",
                        vec2(0.0, 0.0),
                        false,
                        Some(glyph::DOWNLOAD),
                    );
                    play_button(ui, "LAUNCH", vec2(220.0, 48.0), true, None, true);
                    icon(ui, glyph::SETTINGS);
                });
                collapsing_card(
                    ui,
                    "c",
                    "Log",
                    Some(("0 lines", MUTED)),
                    open_state,
                    None,
                    |ui| {
                        ui.label(mono("x", TEXT));
                    },
                );
                segmented_nav(ui, "n", &mut tab, &[(0, "Launch"), (1, "Setup")], Some(1));
            });
            output.textures_delta.clear();
            open_state = false;
        }
        assert_eq!(tab, 0);
    }

    #[test]
    fn desktop_tabs_and_underline_nav_click_and_reject_disabled() {
        let ctx = egui::Context::default();
        let mut clicked_tab = false;
        let mut disabled_clicked = false;
        let mut nav = 0usize;
        let mut tab_rect = Rect::NOTHING;
        let mut disabled_rect = Rect::NOTHING;
        let mut setup_rect = Rect::NOTHING;

        for frame in 0..4 {
            let mut events = Vec::new();
            let target = match frame {
                1 => Some(tab_rect.center()),
                2 => Some(disabled_rect.center()),
                3 => Some(setup_rect.center()),
                _ => None,
            };
            if let Some(pos) = target {
                events.push(egui::Event::PointerMoved(pos));
                events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                });
                events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                });
            }
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(600.0, 200.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let r1 = tab(ui, "Darner", false);
                    tab_rect = r1.rect;
                    clicked_tab |= r1.clicked();
                    let r2 = tab_disabled(ui, "MiniXS", "Unsupported");
                    disabled_rect = r2.rect;
                    disabled_clicked |= r2.clicked();
                    segmented_nav(ui, "sub", &mut nav, &[(0, "Launch"), (1, "Setup")], Some(1));
                },
            );
            out.textures_delta.clear();
            if frame == 0 {
                fn find_text(s: &egui::epaint::Shape, want: &str, out: &mut Option<Rect>) {
                    match s {
                        egui::epaint::Shape::Text(t) if t.galley.text() == want => {
                            *out = Some(t.galley.rect.translate(t.pos.to_vec2()));
                        }
                        egui::epaint::Shape::Vec(v) => v.iter().for_each(|c| find_text(c, want, out)),
                        _ => {}
                    }
                }
                let mut found = None;
                for c in &out.shapes {
                    find_text(&c.shape, "Setup", &mut found);
                }
                setup_rect = found.expect("Setup label");
            }
        }
        assert!(clicked_tab);
        assert!(!disabled_clicked);
        assert_eq!(nav, 1);
    }
}
