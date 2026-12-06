//! The few colours the pages use, all taken from egui's own dark visuals
//! (plus one muted green for "ok"). There is no theme: [`apply`] only picks
//! dark mode.

use eframe::egui;

/// Plain dark mode, egui's default fonts and spacing.
pub fn apply(ctx: &egui::Context) {
    ctx.set_visuals(egui::Visuals::dark());
}

/// Ordinary text.
pub fn text(ui: &egui::Ui) -> egui::Color32 {
    ui.visuals().text_color()
}

/// Secondary text.
pub fn muted(ui: &egui::Ui) -> egui::Color32 {
    ui.visuals().weak_text_color()
}

/// Something to notice but not a failure.
pub fn warn(ui: &egui::Ui) -> egui::Color32 {
    ui.visuals().warn_fg_color
}

/// A failure.
pub fn error(ui: &egui::Ui) -> egui::Color32 {
    ui.visuals().error_fg_color
}

/// Highlights: a value changed from its default, an update waiting.
pub fn accent(ui: &egui::Ui) -> egui::Color32 {
    ui.visuals().hyperlink_color
}

/// A muted green: found, up to date.
pub const OK: egui::Color32 = egui::Color32::from_rgb(0x6f, 0xbf, 0x73);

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
    pub fn color(self, ui: &egui::Ui) -> egui::Color32 {
        match self {
            Tone::Normal => text(ui),
            Tone::Muted => muted(ui),
            Tone::Good => OK,
            Tone::Accent => accent(ui),
            Tone::Warn => warn(ui),
            Tone::Bad => error(ui),
        }
    }
}

/// A group: egui's own framed box.
pub fn group<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<R> {
    ui.group(|ui| {
        ui.set_min_width(ui.available_width());
        add(ui)
    })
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
}
