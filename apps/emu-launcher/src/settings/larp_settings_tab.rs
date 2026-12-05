//! larp's Settings page: every option of larp's own `settings.ini`, edited in
//! place and saved at once, with a Reset to defaults. The page keeps the
//! [`TabState`] and the one [`IniSession`] the Graphics rows use too, so both
//! always show the same file.

use std::ffi::OsString;
use std::time::Instant;

use eframe::egui;

use super::larp_ini::{
    DEFAULT_VALUE, IniError, IniOption, IniSession, LarpIni, POLL_EVERY, running_larp_images,
};
use super::{LarpOptions, Settings, truncate_middle};
use crate::style::{self, Tone};

/// What the page keeps: its own widgets. Nothing here is saved.
#[derive(Debug, Default)]
pub struct TabState {
    /// The filter box's text.
    pub filter: String,
    /// The Reset to defaults dialog is open.
    pub confirm_reset: bool,
    /// Whether each section was open or closed when it last settled (by
    /// name), outside a filter: egui keeps the toggling itself, this is the
    /// state a filter puts back when it ends.
    open: std::collections::HashMap<String, bool>,
    /// A filter was active on the last pass.
    was_filtering: bool,
    /// The last failed write: the option's key (empty: not one option's) and
    /// what went wrong, shown under that row.
    pub error: Option<(String, String)>,
}

// ---------------------------------------------------------------------------
// Pure helpers.

/// Whether an option shows under a filter: every word of the filter (any
/// case) is in the option's label, key or description. An empty filter
/// shows everything.
pub fn option_matches(option: &IniOption, filter: &str) -> bool {
    let haystack = format!("{} {} {}", option.label, option.key, option.description).to_lowercase();
    filter
        .split_whitespace()
        .all(|word| haystack.contains(&word.to_lowercase()))
}

/// The heading of a section of the file.
pub fn section_title(name: &str) -> String {
    match name {
        "picture" => "Tested".to_string(),
        "untested" => "Untested — effect on PC not verified by larp".to_string(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => String::new(),
            }
        }
    }
}

/// Whether a section starts open: the tested one, not the untested.
pub fn section_default_open(name: &str) -> bool {
    name != "untested"
}

/// The environment variable an option names, when the user's own
/// environment (`lookup`) has it set and not empty: it wins over the file.
pub fn env_override(
    option: &IniOption,
    lookup: &dyn Fn(&str) -> Option<OsString>,
) -> Option<String> {
    let name = option.env.as_deref()?;
    lookup(name)
        .filter(|value| !value.is_empty())
        .map(|_| name.to_string())
}

/// "3 changed from default".
pub fn changed_text(count: usize) -> String {
    format!("{count} changed from default")
}

/// What a write needs: the file is there and larp is not running.
pub fn writes_allowed(session: &IniSession) -> bool {
    session.ini().is_some() && !session.busy()
}

/// Writes the changes a pass of the tab made, through the session's one
/// write path (the backup is made before the session's first write). A
/// failure is kept in `state` to be shown under its row; a success clears it.
pub fn apply_writes(state: &mut TabState, session: &mut IniSession, writes: &[(String, String)]) {
    if writes.is_empty() {
        return;
    }
    let pairs: Vec<(&str, String)> = writes
        .iter()
        .map(|(key, value)| (key.as_str(), value.clone()))
        .collect();
    match session.set_many(&pairs) {
        Ok(()) => state.error = None,
        Err(error) => state.error = Some((writes[0].0.clone(), error.to_string())),
    }
}

/// Reset to defaults: every option of settings.ini (through the session's
/// write path, so with the backup) and the launcher's own larp options. No
/// other launcher field is touched. When the file cannot be written (larp is
/// running, no file) nothing is reset. Returns how many settings.ini options
/// changed.
pub fn reset_to_defaults(
    settings: &mut Settings,
    session: &mut IniSession,
) -> Result<usize, IniError> {
    let changed = session.reset_all()?;
    settings.larp = LarpOptions::default();
    Ok(changed)
}

// ---------------------------------------------------------------------------
// Drawing.

/// What the Reset dialog says.
pub const RESET_TEXT: &str = "Reset all of larp's game settings and the launcher's options to their defaults? A backup of settings.ini is kept.";

/// Under the top line while there is no settings file.
pub const MISSING_NOTE: &str = "Launch the game once so larp creates its settings file";

/// Under the top line while larp runs.
pub const RUNNING_NOTE: &str = "Read-only while the game runs — use F10 in-game";

/// The muted wrapped small print under a row.
fn small(ui: &mut egui::Ui, text: String, tone: Tone) {
    let color = tone.color(ui);
    ui.add(egui::Label::new(egui::RichText::new(text).size(10.5).color(color)).wrap());
}

/// One option: its label (the key on hover), its values in a ComboBox with
/// the current one selected, its description and takes-effect text, the
/// environment note and the row's last write error. Returns the value
/// picked, if one was.
fn option_row(
    ui: &mut egui::Ui,
    option: &IniOption,
    editable: bool,
    lookup: &dyn Fn(&str) -> Option<OsString>,
    error: Option<&str>,
) -> Option<String> {
    let changed = option.value != DEFAULT_VALUE;
    let color = if changed {
        style::accent(ui)
    } else {
        style::text(ui)
    };
    let mut picked = None;
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(&option.label).size(12.5).color(color))
            .on_hover_text(&option.key);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_enabled_ui(editable, |ui| {
                egui::ComboBox::from_id_salt(("larp-ini-value", &option.key))
                    .selected_text(egui::RichText::new(&option.value).color(color))
                    .show_ui(ui, |ui| {
                        for value in &option.values {
                            if ui.selectable_label(*value == option.value, value).clicked()
                                && *value != option.value
                            {
                                picked = Some(value.clone());
                            }
                        }
                    });
            });
        });
    });
    let about = match (
        option.description.is_empty(),
        option.takes_effect.is_empty(),
    ) {
        (false, false) => format!("{} {}.", option.description, option.takes_effect),
        (false, true) => option.description.clone(),
        (true, false) => format!("{}.", option.takes_effect),
        (true, true) => String::new(),
    };
    if !about.is_empty() {
        small(ui, about, Tone::Muted);
    }
    if let Some(name) = env_override(option, lookup) {
        small(
            ui,
            format!("overridden by {name} in your environment"),
            Tone::Warn,
        );
    }
    if let Some(error) = error {
        small(ui, format!("Not saved: {error}"), Tone::Bad);
    }
    ui.add_space(4.0);
    picked
}

/// The sections and their rows. Returns the writes the user's picks ask for.
fn sections(
    ui: &mut egui::Ui,
    state: &mut TabState,
    ini: &LarpIni,
    editable: bool,
    lookup: &dyn Fn(&str) -> Option<OsString>,
) -> Vec<(String, String)> {
    let filtering = !state.filter.trim().is_empty();
    let mut writes = Vec::new();
    let mut shown = false;
    for (index, section) in ini.sections().iter().enumerate() {
        let matching: Vec<&IniOption> = ini
            .options()
            .iter()
            .filter(|option| option.section == index && option_matches(option, &state.filter))
            .collect();
        if filtering && matching.is_empty() {
            continue;
        }
        shown = true;
        // A filter opens every section that has a match, and when it ends
        // each section goes back to how it was; otherwise egui's own state
        // (a click, or the default) decides.
        let remembered = state
            .open
            .get(&section.name)
            .copied()
            .unwrap_or_else(|| section_default_open(&section.name));
        let forced = if filtering {
            Some(true)
        } else if state.was_filtering {
            Some(remembered)
        } else {
            None
        };
        let response = egui::CollapsingHeader::new(
            egui::RichText::new(section_title(&section.name))
                .strong()
                .size(13.0),
        )
        .id_salt(("larp-ini-section", &section.name))
        .default_open(section_default_open(&section.name))
        .open(forced)
        .show(ui, |ui| {
            if !section.note.is_empty() {
                small(ui, section.note.clone(), Tone::Muted);
                ui.add_space(4.0);
            }
            for option in &matching {
                let error = state
                    .error
                    .as_ref()
                    .filter(|(key, _)| *key == option.key)
                    .map(|(_, message)| message.as_str());
                if let Some(value) = option_row(ui, option, editable, lookup, error) {
                    writes.push((option.key.clone(), value));
                }
            }
        });
        if forced.is_none() {
            if response.openness >= 1.0 {
                state.open.insert(section.name.clone(), true);
            } else if response.openness <= 0.0 {
                state.open.insert(section.name.clone(), false);
            }
        }
    }
    state.was_filtering = filtering;
    if !shown {
        small(ui, "No settings match.".to_string(), Tone::Muted);
    }
    writes
}

/// Draws the Game settings tab: the file's path, the count of changed
/// options and the Reset button; the filter; the sections. Changes are
/// written at once. `child_running` is whether the launcher's own larp child
/// runs; `compact` is for the narrow window. Returns whether settings.toml
/// has to be saved (a migration or a reset moved launcher fields).
pub fn game_settings_tab(
    ui: &mut egui::Ui,
    state: &mut TabState,
    settings: &mut Settings,
    session: &mut IniSession,
    child_running: bool,
    compact: bool,
) -> bool {
    let mut save = session.tick(
        Instant::now(),
        settings,
        child_running,
        &running_larp_images,
    );
    ui.ctx().request_repaint_after(POLL_EVERY);
    let editable = writes_allowed(session);
    let count = session.ini().map(LarpIni::changed_count);
    let path_text = match session.path() {
        Some(path) => path.display().to_string(),
        None => "settings.ini (not made yet)".to_string(),
    };
    let max = if compact { 30 } else { 56 };
    let mut reset_clicked = false;
    let top = |ui: &mut egui::Ui, reset_clicked: &mut bool| {
        ui.label(
            egui::RichText::new(truncate_middle(&path_text, max))
                .size(11.0)
                .color(style::muted(ui)),
        )
        .on_hover_text(&path_text);
        if let Some(count) = count {
            ui.label(egui::RichText::new(changed_text(count)).size(11.5));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add_enabled(editable, egui::Button::new("Reset to defaults"))
                .clicked()
            {
                *reset_clicked = true;
            }
        });
    };
    if compact {
        ui.label(
            egui::RichText::new(truncate_middle(&path_text, max))
                .size(11.0)
                .color(style::muted(ui)),
        )
        .on_hover_text(&path_text);
        ui.horizontal(|ui| {
            if let Some(count) = count {
                ui.label(egui::RichText::new(changed_text(count)).size(11.5));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(editable, egui::Button::new("Reset to defaults"))
                    .clicked()
                {
                    reset_clicked = true;
                }
            });
        });
    } else {
        ui.horizontal(|ui| top(ui, &mut reset_clicked));
    }
    if reset_clicked {
        state.confirm_reset = true;
    }
    if session.ini().is_none() {
        small(ui, MISSING_NOTE.to_string(), Tone::Muted);
    } else if session.busy() {
        small(ui, RUNNING_NOTE.to_string(), Tone::Warn);
    }
    if let Some((key, message)) = &state.error
        && key.is_empty()
    {
        small(ui, format!("Not saved: {message}"), Tone::Bad);
    }
    ui.add_space(4.0);
    ui.add(
        egui::TextEdit::singleline(&mut state.filter)
            .hint_text("Filter settings…")
            .desired_width(f32::INFINITY),
    );
    ui.add_space(6.0);

    let lookup = |name: &str| std::env::var_os(name);
    let writes = match session.ini().cloned() {
        Some(ini) => sections(ui, state, &ini, editable, &lookup),
        None => Vec::new(),
    };
    apply_writes(state, session, &writes);

    if state.confirm_reset {
        let mut decision = None;
        egui::Window::new("Reset to defaults")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ui.ctx(), |ui| {
                ui.set_max_width(320.0);
                ui.add(egui::Label::new(RESET_TEXT).wrap());
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        decision = Some(false);
                    }
                    if ui.button("Reset").clicked() {
                        decision = Some(true);
                    }
                });
            });
        match decision {
            Some(true) => {
                match reset_to_defaults(settings, session) {
                    Ok(_) => {
                        state.error = None;
                        save = true;
                    }
                    Err(error) => state.error = Some((String::new(), error.to_string())),
                }
                state.confirm_reset = false;
            }
            Some(false) => state.confirm_reset = false,
            None => {}
        }
    }
    save
}

#[cfg(test)]
mod tests {
    use super::super::larp_ini::tests::{fixture, session_for, world};
    use super::super::larp_ui::{self, IniView};
    use super::super::{
        LarpDisplay, LarpFpsCap, LarpFrameGen, LarpProfile, LarpTextures, LarpUpscaler,
    };
    use super::*;
    use std::time::Duration;

    fn ini() -> LarpIni {
        LarpIni::parse(&fixture("\n"))
    }

    fn nothing(_: &str) -> Option<OsString> {
        None
    }

    #[test]
    fn the_filter_matches_label_key_and_description_in_any_case() {
        let ini = ini();
        let option = |key: &str| ini.option(key).expect("an option").clone();
        let frame_rate = option("frame_rate");
        // Empty (or blank) matches everything.
        assert!(option_matches(&frame_rate, ""));
        assert!(option_matches(&frame_rate, "   "));
        // The label, any case.
        assert!(option_matches(&frame_rate, "frame-rate"));
        assert!(option_matches(&frame_rate, "CAP"));
        // The key.
        assert!(option_matches(&frame_rate, "frame_rate"));
        assert!(option_matches(&option("upscaler_mode"), "UPSCALER_MODE"));
        // The description.
        assert!(option_matches(&frame_rate, "aims"));
        // Every word has to match, in any order.
        assert!(option_matches(&frame_rate, "cap frames"));
        assert!(option_matches(&frame_rate, "frames CAP"));
        assert!(!option_matches(&frame_rate, "cap upscales"));
        // No match.
        assert!(!option_matches(&frame_rate, "reflex"));
        // The takes-effect text and values are not searched.
        assert!(!option_matches(&frame_rate, "at once"));
        // Over the whole fixture.
        let hits = |filter: &str| {
            ini.options()
                .iter()
                .filter(|o| option_matches(o, filter))
                .count()
        };
        assert_eq!(hits(""), ini.options().len());
        let upscal: Vec<&str> = ini
            .options()
            .iter()
            .filter(|o| option_matches(o, "upscal"))
            .map(|o| o.key.as_str())
            .collect();
        assert_eq!(upscal, ["upscaler", "upscaler_mode"], "{upscal:?}");
        assert_eq!(hits("zzz"), 0);
    }

    #[test]
    fn titles_defaults_and_counts() {
        assert_eq!(section_title("picture"), "Tested");
        assert_eq!(
            section_title("untested"),
            "Untested — effect on PC not verified by larp"
        );
        assert_eq!(section_title("other"), "Other");
        assert!(section_default_open("picture"));
        assert!(!section_default_open("untested"));
        assert_eq!(changed_text(0), "0 changed from default");
        assert_eq!(changed_text(3), "3 changed from default");
        // The fixture has three options off default.
        assert_eq!(ini().changed_count(), 3);
    }

    #[test]
    fn an_environment_override_is_noted_only_when_set_and_not_empty() {
        let ini = ini();
        let frame_rate = ini.option("frame_rate").expect("an option");
        let no_env = ini.option("gamma").expect("an option");
        let with = |name: &'static str, value: &'static str| {
            move |asked: &str| (asked == name).then(|| OsString::from(value))
        };
        assert_eq!(env_override(frame_rate, &nothing), None);
        assert_eq!(
            env_override(frame_rate, &with("LARP_FRAME_RATE", "30")),
            Some("LARP_FRAME_RATE".to_string())
        );
        assert_eq!(env_override(frame_rate, &with("LARP_FRAME_RATE", "")), None);
        assert_eq!(
            env_override(frame_rate, &with("LARP_UPSCALER", "fsr")),
            None
        );
        assert_eq!(env_override(no_env, &with("LARP_FRAME_RATE", "30")), None);
    }

    /// A launcher's settings with every launcher field off its default (the
    /// larp ones and a few others the reset must not touch).
    fn busy_settings(base: Settings) -> Settings {
        Settings {
            close_on_launch: !base.close_on_launch,
            larp_last_check: Some(42),
            larp: LarpOptions {
                display: LarpDisplay::Windowed,
                fps_cap: LarpFpsCap::Fps30,
                upscaler: LarpUpscaler::Off,
                frame_generation: LarpFrameGen::X3,
                profile: LarpProfile::SeriesS,
                textures: LarpTextures::Optimized,
                quiet_logs: true,
                ..Default::default()
            },
            ..base
        }
    }

    #[test]
    fn reset_to_defaults_resets_the_file_and_the_launchers_larp_options_only() {
        let text = fixture("\n");
        let mut world = world(Some(&text));
        let before = busy_settings(world.settings.clone());
        world.settings = before.clone();
        let mut session = session_for(&world);
        let none = || Vec::new();
        // A tick sees the file; the migration moves the launcher's six
        // values into it, so reset after that as in the real window.
        let _ = session.tick(Instant::now(), &mut world.settings, false, &none);
        assert!(session.ini().is_some());
        let changed = reset_to_defaults(&mut world.settings, &mut session).expect("a reset");
        assert!(changed >= 3, "the file had off-default options: {changed}");
        // settings.ini: every option at default, only values changed.
        let after = std::fs::read_to_string(&world.ini).expect("read");
        let reread = LarpIni::parse(&after);
        assert!(reread.options().iter().all(|o| o.value == "default"));
        assert_eq!(reread.options().len(), ini().options().len());
        assert_eq!(after.lines().count(), text.lines().count());
        // The backup is the file as it was.
        let backup = world
            .ini
            .with_file_name(super::super::larp_ini::BACKUP_NAME);
        assert_eq!(std::fs::read_to_string(backup).expect("a backup"), text);
        // The launcher's larp options are all at their defaults.
        assert_eq!(world.settings.larp, LarpOptions::default());
        assert_eq!(world.settings.larp.display, LarpDisplay::Borderless);
        assert_eq!(world.settings.larp.profile, LarpProfile::SeriesX);
        assert_eq!(world.settings.larp.textures, LarpTextures::Quality);
        assert!(!world.settings.larp.quiet_logs);
        // Nothing else of the launcher moved.
        let mut expected = before;
        expected.larp = LarpOptions::default();
        assert_eq!(world.settings, expected);
        assert!(world.settings.close_on_launch != Settings::default().close_on_launch);
        assert_eq!(world.settings.larp_last_check, Some(42));
        assert!(world.settings.game_dir.is_some() && world.settings.larp_exe.is_some());
    }

    #[test]
    fn a_reset_that_cannot_write_changes_nothing() {
        let text = fixture("\n");
        let mut world = world(Some(&text));
        world.settings = busy_settings(world.settings.clone());
        let mut session = session_for(&world);
        let none = || Vec::new();
        // larp runs: the session is busy, so the migration is waiting too.
        let _ = session.tick(Instant::now(), &mut world.settings, true, &none);
        assert!(session.busy());
        let launcher = world.settings.clone();
        assert!(reset_to_defaults(&mut world.settings, &mut session).is_err());
        assert_eq!(world.settings, launcher, "no launcher option moved");
        assert_eq!(std::fs::read_to_string(&world.ini).expect("read"), text);
        // No file: the same.
        let mut missing = super::super::larp_ini::tests::world(None);
        missing.settings = busy_settings(missing.settings.clone());
        let mut session = session_for(&missing);
        let _ = session.tick(Instant::now(), &mut missing.settings, false, &none);
        let launcher = missing.settings.clone();
        assert_eq!(
            reset_to_defaults(&mut missing.settings, &mut session),
            Err(IniError::NoFile)
        );
        assert_eq!(missing.settings, launcher);
    }

    #[test]
    fn writes_are_refused_while_larp_runs_and_without_a_file() {
        let text = fixture("\n");
        let mut world = world(Some(&text));
        let mut session = session_for(&world);
        let mut state = TabState::default();
        let none = || Vec::new();
        let write = vec![("frame_rate".to_string(), "40".to_string())];
        // Free: allowed, written, the backup made, the error cleared.
        let _ = session.tick(Instant::now(), &mut world.settings, false, &none);
        assert!(writes_allowed(&session));
        state.error = Some(("old".into(), "old".into()));
        apply_writes(&mut state, &mut session, &write);
        assert_eq!(state.error, None);
        assert_eq!(session.ini().and_then(|i| i.get("frame_rate")), Some("40"));
        // Running: refused, the error kept for the row, the file untouched.
        let later = Instant::now() + Duration::from_secs(3);
        let _ = session.tick(later, &mut world.settings, true, &none);
        assert!(!writes_allowed(&session));
        let before = std::fs::read_to_string(&world.ini).expect("read");
        apply_writes(
            &mut state,
            &mut session,
            &[("frame_rate".to_string(), "60".to_string())],
        );
        assert_eq!(
            state.error,
            Some(("frame_rate".into(), "larp is running".into()))
        );
        assert_eq!(std::fs::read_to_string(&world.ini).expect("read"), before);
        // No file: not allowed either.
        let missing = super::super::larp_ini::tests::world(None);
        let mut session = session_for(&missing);
        assert!(!writes_allowed(&session));
        apply_writes(&mut state, &mut session, &write);
        assert_eq!(
            state.error,
            Some(("frame_rate".into(), IniError::NoFile.to_string()))
        );
        assert!(!missing.ini.exists());
        // No changes: nothing happens at all.
        let keep = state.error.clone();
        apply_writes(&mut state, &mut session, &[]);
        assert_eq!(state.error, keep);
    }

    /// The Graphics rows on the Play tab and this tab read one session: a
    /// change made through the tab is what the Graphics row shows, and the
    /// other way round.
    #[test]
    fn the_graphics_rows_and_the_tab_agree() {
        let text = fixture("\n");
        let mut world = world(Some(&text));
        let mut session = session_for(&world);
        let mut state = TabState::default();
        let none = || Vec::new();
        let _ = session.tick(Instant::now(), &mut world.settings, false, &none);
        let launcher = LarpOptions::default();
        let row = |session: &IniSession| larp_ui::effective(&launcher, session.ini());
        assert_eq!(row(&session).fps_cap, LarpFpsCap::GameDefault);
        // A change through the tab...
        apply_writes(
            &mut state,
            &mut session,
            &[
                ("frame_rate".to_string(), "40".to_string()),
                ("upscaler".to_string(), "dlss".to_string()),
                ("texture_detail".to_string(), "2 levels down".to_string()),
            ],
        );
        // ...is what the Graphics row reads.
        let view = row(&session);
        assert_eq!(view.fps_cap, LarpFpsCap::Fps40);
        assert_eq!(view.upscaler, LarpUpscaler::Dlss);
        assert_eq!(view.textures, LarpTextures::Optimized);
        // A change through the Graphics row (its ini edits) is what the tab
        // reads.
        let after = LarpOptions {
            fps_cap: LarpFpsCap::Fps60,
            ..view
        };
        let edits = larp_ui::ini_edits(&view, &after);
        let writes: Vec<(String, String)> = edits
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect();
        apply_writes(&mut state, &mut session, &writes);
        assert_eq!(session.ini().and_then(|i| i.get("frame_rate")), Some("60"));
        // And both read the same text the file has on disk.
        let on_disk = LarpIni::parse(&std::fs::read_to_string(&world.ini).expect("read"));
        assert_eq!(on_disk.get("frame_rate"), Some("60"));
        assert_eq!(on_disk.get("upscaler"), Some("dlss"));
        // The Graphics view of the same ini is editable only when the tab's
        // is.
        let free = IniView {
            ini: session.ini(),
            larp_running: session.busy(),
        };
        assert_eq!(free.editable(), writes_allowed(&session));
    }

    /// A headless pass of the tab (no clicks): the text it draws.
    fn drawn(
        state: &mut TabState,
        settings: &mut Settings,
        session: &mut IniSession,
        compact: bool,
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
        // Two passes: egui lays a new window out invisibly the first time.
        let ctx = egui::Context::default();
        let mut output = egui::FullOutput::default();
        for _ in 0..2 {
            output = ctx.run_ui(egui::RawInput::default(), |ui| {
                game_settings_tab(ui, state, settings, session, false, compact);
            });
            output.textures_delta.clear();
        }
        output.textures_delta.clear();
        let mut lines = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut lines);
        }
        lines.join("\n")
    }

    #[test]
    fn the_tab_renders_its_sections_filter_and_reset() {
        let text = fixture("\n");
        for compact in [false, true] {
            let mut world = world(Some(&text));
            let mut session = session_for(&world);
            let mut state = TabState::default();
            let none = || Vec::new();
            let _ = session.tick(Instant::now(), &mut world.settings, false, &none);
            let before = std::fs::read_to_string(&world.ini).expect("read");
            let page = drawn(&mut state, &mut world.settings, &mut session, compact);
            // The top line, the filter, the Reset button.
            assert!(page.contains("changed from default"), "{page}");
            assert!(page.contains("3 changed from default"), "{page}");
            assert!(page.contains("Reset to defaults"), "{page}");
            assert!(page.contains("settings.ini"), "{page}");
            // Tested is open with its note and rows; Untested is a collapsed
            // heading.
            assert!(page.contains("Tested"), "{page}");
            assert!(
                page.contains("Settings whose effect was read in the title's code."),
                "{page}"
            );
            assert!(page.contains("Frame-rate cap"), "{page}");
            assert!(page.contains("Output size the title renders at."), "{page}");
            assert!(page.contains("Takes effect at the next start"), "{page}");
            assert!(
                page.contains("Untested — effect on PC not verified by larp"),
                "{page}"
            );
            assert!(!page.contains("Desired frame rate"), "collapsed: {page}");
            // The non-default value shows as the selected text.
            assert!(page.contains("balanced"), "{page}");
            // No dialog until Reset is asked for.
            assert!(!page.contains("A backup of settings.ini is kept"), "{page}");
            // A filter that matches an untested option opens that section
            // and hides the others.
            state.filter = "desired".to_string();
            let page = drawn(&mut state, &mut world.settings, &mut session, compact);
            assert!(page.contains("Desired frame rate"), "expanded: {page}");
            assert!(
                page.contains("A frame rate the title keeps beside the cap."),
                "{page}"
            );
            assert!(!page.contains("Frame-rate cap"), "{page}");
            assert!(!page.contains("Resolution"), "{page}");
            // No match: a line says so.
            state.filter = "zzz".to_string();
            let page = drawn(&mut state, &mut world.settings, &mut session, compact);
            assert!(page.contains("No settings match."), "{page}");
            // Clearing the filter puts the sections back: Tested open,
            // Untested closed again.
            state.filter.clear();
            let page = drawn(&mut state, &mut world.settings, &mut session, compact);
            assert!(page.contains("Frame-rate cap"), "back: {page}");
            assert!(!page.contains("Desired frame rate"), "back: {page}");
            // Drawing changed nothing.
            assert_eq!(std::fs::read_to_string(&world.ini).expect("read"), before);
        }
    }

    #[test]
    fn the_reset_dialog_says_what_it_does() {
        let text = fixture("\n");
        let mut world = world(Some(&text));
        let mut session = session_for(&world);
        let mut state = TabState {
            confirm_reset: true,
            ..Default::default()
        };
        let none = || Vec::new();
        let _ = session.tick(Instant::now(), &mut world.settings, false, &none);
        let page = drawn(&mut state, &mut world.settings, &mut session, false);
        assert!(page.contains(RESET_TEXT), "{page}");
        assert!(page.contains("Cancel") && page.contains("Reset"), "{page}");
        // Open and not answered: nothing is reset.
        assert!(state.confirm_reset);
        assert_eq!(std::fs::read_to_string(&world.ini).expect("read"), text);
    }

    #[test]
    fn the_missing_and_running_states_say_so_and_offer_no_rows_or_reset() {
        // No file.
        let mut missing = world(None);
        let mut session = session_for(&missing);
        let mut state = TabState::default();
        let page = drawn(&mut state, &mut missing.settings, &mut session, false);
        assert!(page.contains(MISSING_NOTE), "{page}");
        assert!(!page.contains("changed from default"), "{page}");
        assert!(!page.contains("Frame-rate cap"), "{page}");
        // larp running: the rows are there, the note says read-only.
        let text = fixture("\n");
        let mut running = world(Some(&text));
        let mut session = session_for(&running);
        // `game_settings_tab` ticks with `child_running = false`; make the
        // session busy by a tick that sees a larp image first.
        let larp_exe = running.settings.larp_exe.clone().expect("a larp exe");
        let image = move || vec![larp_exe.clone()];
        let _ = session.tick(Instant::now(), &mut running.settings, false, &image);
        assert!(session.busy());
        let page = drawn(&mut state, &mut running.settings, &mut session, false);
        assert!(page.contains(RUNNING_NOTE), "{page}");
        assert!(page.contains("Frame-rate cap"), "{page}");
        assert!(!page.contains(MISSING_NOTE), "{page}");
    }
}
