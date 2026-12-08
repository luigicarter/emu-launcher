//! The Flags page (Settings › Flags): larp's `LARP_*` switches, passed to
//! larp at launch, for fixes and testing. The list is larp's own
//! documentation ([`crate::larp_flags`]); the launcher's own switches come
//! first, then the documentation's sections, then the user's own. Choices are
//! saved at once in settings.toml and apply at the next launch.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use eframe::egui;

use super::larp_ini::LarpIni;
use super::{Settings, truncate_middle};
use crate::fuzzy::{self, Fields, Hit};
use crate::larp_flags::{self as flags, Catalog, Control, Flag, FlagState, Managed};
use crate::style::{self, Tone};

/// How often the list and the automatic values are looked at again.
const REFRESH_EVERY: Duration = Duration::from_secs(2);

/// What the page keeps: its own widgets and the list it loaded. Nothing here
/// is saved.
#[derive(Default)]
pub struct FlagsState {
    pub filter: String,
    /// The Reset dialog is open.
    pub confirm_reset: bool,
    /// The "Add a flag" row's text.
    pub new_name: String,
    pub new_value: String,
    pub add_error: Option<String>,
    catalog: Option<Catalog>,
    catalog_key: Option<(Option<PathBuf>, PathBuf)>,
    loaded_at: Option<Instant>,
    automatic: Vec<(String, String)>,
    /// A background download of larp's list for the installed release.
    fetching: Option<Receiver<Result<usize, String>>>,
    /// Homes a download was started for (once each per session).
    fetch_tried: HashSet<PathBuf>,
    /// The last download's failure, shown under the source line.
    pub fetch_error: Option<String>,
}

// ---------------------------------------------------------------------------
// Pure helpers.

/// Whether a switch shows under a search: every word of the query matches
/// (fuzzily, see [`crate::fuzzy`]) its name or its description. An empty
/// query shows everything.
pub fn flag_matches(name: &str, description: &str, filter: &str) -> bool {
    fuzzy::match_fields(filter, &flag_fields(name, description)).is_some()
}

/// What a query is matched against for a switch: its name (as the label, key
/// and variable alike) and its description.
pub fn flag_fields<'a>(name: &'a str, description: &'a str) -> Fields<'a> {
    Fields {
        label: name,
        key: name,
        env: name,
        description,
    }
}

/// "12 results".
pub fn results_text(count: usize) -> String {
    match count {
        1 => "1 result".to_string(),
        n => format!("{n} results"),
    }
}

/// What the page says when a search finds nothing.
pub fn no_match_text(query: &str) -> String {
    format!("No flags match '{}'", query.trim())
}

/// The text a row's choice box shows for the user's state.
pub fn state_label(state: &FlagState, default_label: &str) -> String {
    match state {
        FlagState::Default => default_label.to_string(),
        FlagState::Value(value) => value.clone(),
        FlagState::Off => "Off (not passed)".to_string(),
    }
}

/// What the Default entry of a choice box says: for a launcher-managed
/// switch "Default (automatic)", else what larp does without the variable.
pub fn default_label(flag: Option<&Flag>, managed: bool) -> String {
    if managed {
        return "Default (automatic)".to_string();
    }
    match flag {
        Some(flag) => format!("Default ({})", flag.default_text()),
        None => "Default".to_string(),
    }
}

/// How a row is edited: the documentation's control, else the launcher's
/// hint (a managed switch the documentation does not list), else free text.
pub fn control_of(flag: Option<&Flag>, managed: Option<&Managed>) -> Control {
    match (flag, managed) {
        (Some(flag), _) => flag.control(),
        (None, Some(managed)) => Control::Text {
            hint: managed.hint.to_string(),
        },
        (None, None) => Control::Text {
            hint: "value".to_string(),
        },
    }
}

/// What a row's description says: the launcher's note for a managed switch
/// (with larp's own text after it when the documentation lists it too).
pub fn description_of(flag: Option<&Flag>, managed: Option<&Managed>) -> String {
    match (flag, managed) {
        (Some(flag), Some(managed)) => {
            format!(
                "{} larp's note: {}",
                managed.summary,
                flag.description_text()
            )
        }
        (Some(flag), None) => flag.description_text(),
        (None, Some(managed)) => managed.summary.to_string(),
        (None, None) => "Not in larp's list; passed as you typed it.".to_string(),
    }
}

impl FlagsState {
    /// The list now loaded (the bundled one until the first look).
    pub fn catalog(&self) -> Catalog {
        self.catalog
            .clone()
            .unwrap_or_else(|| flags::bundled_for(None))
    }

    /// Looks again at where the list comes from (when the folders changed or
    /// two seconds passed), at what the launcher passes on its own, and at a
    /// finished download; starts the download of larp's list for the
    /// installed release once per home when there is none saved.
    pub fn refresh(&mut self, settings: &Settings, now: Instant) {
        let repo = settings.resolved_larp_repo();
        let home = flags::home_of(settings);
        let mut reload = self.catalog_key.as_ref() != Some(&(repo.clone(), home.clone()))
            || self
                .loaded_at
                .is_none_or(|at| now.duration_since(at) >= REFRESH_EVERY);
        if let Some(rx) = &self.fetching {
            match rx.try_recv() {
                Ok(result) => {
                    self.fetching = None;
                    self.fetch_error = result.err();
                    reload = true;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.fetching = None,
            }
        }
        if self.fetching.is_none()
            && !self.fetch_tried.contains(&home)
            && let Some(tag) = flags::wants_fetch(&home)
        {
            self.fetch_tried.insert(home.clone());
            let (tx, rx) = channel();
            let target = home.clone();
            std::thread::spawn(move || {
                let _ = tx.send(flags::fetch_and_save(&target, &tag, &flags::fetch_doc));
            });
            self.fetching = Some(rx);
        }
        if reload {
            self.catalog = Some(flags::catalog_for(repo.as_deref(), &home));
            self.catalog_key = Some((repo, home));
            self.loaded_at = Some(now);
            self.automatic = crate::launch::larp::automatic_env(settings);
        }
    }

    /// Something runs in the background.
    pub fn busy(&self) -> bool {
        self.fetching.is_some()
    }
}

// ---------------------------------------------------------------------------
// Drawing.

/// What the Reset dialog says.
pub const RESET_TEXT: &str = "Clear every flag you set (values and \"off\" choices)? The launcher's own automatic flags stay as they are.";

/// The page's intro line.
pub const INTRO: &str = "larp's LARP_* switches, passed to larp when you launch. For fixes and testing; changes apply at the next launch.";

fn small(ui: &mut egui::Ui, text: impl Into<String>, tone: Tone) {
    style::note(ui, text, tone);
}

/// A flag's name in the monospace face: the matched letters of a search in the
/// accent colour.
fn name_label(ui: &mut egui::Ui, name: &str, color: egui::Color32, hit: Option<&Hit>) {
    let font = egui::FontId::new(style::size::MONO + 0.5, egui::FontFamily::Monospace);
    match hit {
        Some(hit) if !hit.label.is_empty() => {
            ui.add(
                egui::Label::new(fuzzy::highlighted(
                    name,
                    &hit.label,
                    font,
                    color,
                    style::ACCENT,
                ))
                .selectable(false),
            );
        }
        _ => {
            ui.add(
                egui::Label::new(egui::RichText::new(name).font(font).color(color))
                    .selectable(false),
            );
        }
    }
}

/// The dot slot at the left of a row: filled in the accent colour when the
/// row is changed.
fn changed_dot(ui: &mut egui::Ui, changed: bool) {
    let (slot, _) = ui.allocate_exact_size(egui::vec2(10.0, 18.0), egui::Sense::hover());
    if changed {
        ui.painter()
            .circle_filled(slot.center(), 3.5, style::ACCENT);
    }
}

/// One switch: a dot when changed, its name, the control, a reset when
/// changed, the automatic value or larp's default and the description.
/// Returns whether the user's choice changed.
#[allow(clippy::too_many_arguments)]
fn flag_row(
    ui: &mut egui::Ui,
    name: &str,
    flag: Option<&Flag>,
    managed: Option<&Managed>,
    settings: &mut Settings,
    automatic: &[(String, String)],
    hit: Option<&Hit>,
    tag: Option<&str>,
) -> bool {
    let state = flags::state_of(settings, name);
    let changed = state != FlagState::Default;
    let mut next: Option<FlagState> = None;
    let control = control_of(flag, managed);
    style::hover_row(ui, |ui| {
        egui::Sides::new().shrink_left().show(
            ui,
            |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.horizontal(|ui| {
                        changed_dot(ui, changed);
                        name_label(ui, name, style::TEXT, hit);
                        if let Some(tag) = tag {
                            style::chip(ui, tag, Tone::Muted);
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.add_space(14.0);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            if managed.is_some() {
                                let inherited =
                                    std::env::var_os(name).is_some_and(|value| !value.is_empty());
                                small(
                                    ui,
                                    flags::automatic_text(name, automatic, inherited),
                                    Tone::Muted,
                                );
                            }
                            if let Some(flag) = flag {
                                small(
                                    ui,
                                    format!("larp default: {}", flag.default_text()),
                                    Tone::Muted,
                                );
                            }
                            small(ui, description_of(flag, managed), Tone::Muted);
                        });
                    });
                });
            },
            |ui| {
                match &control {
                    Control::Choices(choices) => {
                        let default = default_label(flag, managed.is_some());
                        egui::ComboBox::from_id_salt(("larp-flag", name))
                            .selected_text(state_label(&state, &default))
                            .width(190.0)
                            .show_ui(ui, |ui| {
                                if ui
                                    .selectable_label(state == FlagState::Default, &default)
                                    .clicked()
                                {
                                    next = Some(FlagState::Default);
                                }
                                for choice in choices {
                                    let on = state == FlagState::Value(choice.clone());
                                    if ui.selectable_label(on, choice).clicked() {
                                        next = Some(FlagState::Value(choice.clone()));
                                    }
                                }
                                // A value typed into settings.toml by hand.
                                if let FlagState::Value(value) = &state
                                    && !choices.contains(value)
                                {
                                    let _ = ui.selectable_label(true, value);
                                }
                                if managed.is_some()
                                    && ui
                                        .selectable_label(
                                            state == FlagState::Off,
                                            "Off (not passed)",
                                        )
                                        .clicked()
                                {
                                    next = Some(FlagState::Off);
                                }
                            });
                    }
                    Control::Text { hint } => {
                        let mut text = match &state {
                            FlagState::Value(value) => value.clone(),
                            _ => String::new(),
                        };
                        let edit = ui.add_enabled(
                            state != FlagState::Off,
                            egui::TextEdit::singleline(&mut text)
                                .hint_text(truncate_middle(hint, 28))
                                .margin(egui::Margin::symmetric(10, 7))
                                .desired_width(160.0),
                        );
                        if edit.changed() {
                            next = Some(FlagState::Value(text));
                        }
                        if managed.is_some() {
                            let mut off = state == FlagState::Off;
                            if ui.checkbox(&mut off, "Off").changed() {
                                next = Some(if off {
                                    FlagState::Off
                                } else {
                                    FlagState::Default
                                });
                            }
                        }
                    }
                }
                if changed && style::small_button(ui, "Reset").clicked() {
                    next = Some(FlagState::Default);
                }
            },
        );
    });
    match next {
        Some(next) => flags::set_state(settings, name, next),
        None => false,
    }
}

/// A switch that is really another setting: its name, where it is set (no
/// control, no override), what the launcher passes on its own, and a button to
/// jump to the Game setting. Returns the Game setting's label when that
/// button was clicked.
fn pointer_row(
    ui: &mut egui::Ui,
    name: &str,
    owner: &flags::Owner,
    automatic: Option<String>,
    description: String,
    hit: Option<&Hit>,
    tag: Option<&str>,
) -> Option<String> {
    let mut open = None;
    style::hover_row(ui, |ui| {
        egui::Sides::new().shrink_left().show(
            ui,
            |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.horizontal(|ui| {
                        changed_dot(ui, false);
                        name_label(ui, name, style::MUTED, hit);
                        if let Some(tag) = tag {
                            style::chip(ui, tag, Tone::Muted);
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.add_space(14.0);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            if let Some(automatic) = automatic {
                                small(ui, automatic, Tone::Muted);
                            }
                            small(ui, description, Tone::Muted);
                        });
                    });
                });
            },
            |ui| {
                if let flags::Owner::GameSetting { label, .. } = owner
                    && style::small_button(ui, "Open").clicked()
                {
                    open = Some(label.clone());
                }
                ui.label(
                    egui::RichText::new(owner.pointer())
                        .size(style::size::FIELD)
                        .color(style::MUTED),
                );
            },
        );
    });
    open
}

/// The rows of a group, with thin dividers between them.
fn rows_in<T>(
    ui: &mut egui::Ui,
    rows: impl IntoIterator<Item = T>,
    mut draw: impl FnMut(&mut egui::Ui, T),
) {
    for (position, row) in rows.into_iter().enumerate() {
        if position > 0 {
            style::divider(ui);
        }
        draw(ui, row);
    }
}

/// One group: a collapsible card with the rows' count on its header.
fn group(
    ui: &mut egui::Ui,
    state: &mut FlagsState,
    title: &str,
    meta: &str,
    default_open: bool,
    add: impl FnOnce(&mut egui::Ui, &mut FlagsState),
) {
    style::collapsing_card(
        ui,
        ("larp-flags-group", title),
        title,
        Some((meta, style::MUTED)),
        default_open,
        None,
        |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            add(ui, state)
        },
    );
}

/// What a pass of the page asks of its caller.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct FlagsOutput {
    /// settings.toml has to be saved.
    pub save: bool,
    /// The user wants to see this Game setting (by label): switch to the Game
    /// settings tab with the filter set to it.
    pub open_game_setting: Option<String>,
}

/// Where a row of a search came from.
enum Source<'a> {
    /// A switch the launcher sets on its own.
    Managed(&'static Managed),
    /// One of larp's documented switches.
    Doc(&'a Flag),
    /// A switch the user added.
    Custom,
}

/// One candidate of a search.
struct Entry<'a> {
    name: String,
    description: String,
    group: String,
    source: Source<'a>,
}

/// A switch the user added: its name, its value box and Remove. A name that
/// is really another setting is shown with why it is not applied. Returns
/// whether settings.toml changed.
fn custom_row(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    name: &str,
    ini: Option<&LarpIni>,
    hit: Option<&Hit>,
    tag: Option<&str>,
) -> bool {
    let mut save = false;
    // Stored for a name that is really another setting: not applied; shown
    // with why, and a way to remove it.
    let stale = flags::owner_of(name, ini);
    style::hover_row(ui, |ui| {
        egui::Sides::new().shrink_left().show(
            ui,
            |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.horizontal(|ui| {
                        changed_dot(ui, stale.is_none());
                        let color = if stale.is_some() {
                            style::WARN
                        } else {
                            style::TEXT
                        };
                        name_label(ui, name, color, hit);
                        if let Some(tag) = tag {
                            style::chip(ui, tag, Tone::Muted);
                        }
                    });
                    if let Some(owner) = &stale {
                        ui.horizontal(|ui| {
                            ui.add_space(14.0);
                            small(
                                ui,
                                format!("Not applied: {}", owner.refusal(name)),
                                Tone::Warn,
                            );
                        });
                    }
                });
            },
            |ui| {
                if style::small_button(ui, "Remove").clicked() {
                    flags::set_state(settings, name, FlagState::Default);
                    save = true;
                }
                if stale.is_none() {
                    let mut text = match flags::state_of(settings, name) {
                        FlagState::Value(value) => value,
                        _ => String::new(),
                    };
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut text)
                                .margin(egui::Margin::symmetric(10, 7))
                                .desired_width(160.0),
                        )
                        .changed()
                    {
                        // Emptied: kept as a blank value until removed.
                        settings.larp_flags.insert(name.to_string(), text);
                        save = true;
                    }
                }
            },
        );
    });
    save
}

/// Draws the Flags page. `ini` is larp's settings.ini as last read: the
/// options it names an environment variable for are not flags (they are
/// shown as pointers to Game settings). While the search has words the
/// groups give way to one ranked list of the matching switches.
pub fn flags_tab(
    ui: &mut egui::Ui,
    state: &mut FlagsState,
    settings: &mut Settings,
    ini: Option<&LarpIni>,
) -> FlagsOutput {
    state.refresh(settings, Instant::now());
    ui.ctx().request_repaint_after(if state.busy() {
        Duration::from_millis(250)
    } else {
        REFRESH_EVERY
    });
    let mut save = false;
    let mut open_game_setting: Option<String> = None;
    let catalog = state.catalog();
    let automatic = state.automatic.clone();

    small(ui, INTRO, Tone::Muted);
    small(ui, format!("List: {}", catalog.source), Tone::Muted);
    if state.busy() {
        small(ui, "Getting larp's list for your release…", Tone::Muted);
    }
    if let Some(error) = &state.fetch_error {
        style::banner(
            ui,
            Tone::Warn,
            &format!("Could not get larp's list for your release ({error}); using the list above."),
            None,
        );
    }
    ui.add_space(2.0);
    let count = flags::changed_count(settings, ini);
    let stored = !flags::set_names(settings).is_empty();
    ui.horizontal(|ui| {
        ui.set_min_height(36.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add_enabled_ui(stored, |ui| {
                    style::danger_button(ui, "Reset flags to defaults")
                })
                .inner
                .clicked()
            {
                state.confirm_reset = true;
            }
            ui.label(
                egui::RichText::new(format!("{count} changed from default"))
                    .size(style::size::FIELD)
                    .color(if count > 0 {
                        style::ACCENT
                    } else {
                        style::MUTED
                    }),
            );
            style::search_field(ui, &mut state.filter, "Search flags…");
        });
    });
    ui.add_space(4.0);

    let query = state.filter.trim().to_string();
    let custom_all = flags::custom_names(settings, &catalog, ini);

    if !query.is_empty() {
        // One flat list, best match first, each row tagged with its group.
        let mut entries: Vec<Entry<'_>> = Vec::new();
        for entry in flags::MANAGED.iter() {
            let doc = catalog.flag(entry.name);
            entries.push(Entry {
                name: entry.name.to_string(),
                description: description_of(doc, Some(entry)),
                group: "Set by the launcher".to_string(),
                source: Source::Managed(entry),
            });
        }
        for section in &catalog.sections {
            for flag in section
                .flags
                .iter()
                .filter(|flag| flags::managed(&flag.name).is_none())
            {
                entries.push(Entry {
                    name: flag.name.clone(),
                    description: flag.description_text(),
                    group: section.title.clone(),
                    source: Source::Doc(flag),
                });
            }
        }
        for name in &custom_all {
            entries.push(Entry {
                name: name.clone(),
                description: String::new(),
                group: "Your own flags".to_string(),
                source: Source::Custom,
            });
        }
        let ranked = fuzzy::rank(&entries, &query, |entry| {
            flag_fields(&entry.name, &entry.description)
        });
        if ranked.is_empty() {
            small(ui, no_match_text(&query), Tone::Muted);
        } else {
            small(ui, results_text(ranked.len()), Tone::Muted);
            style::card_untitled(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                rows_in(ui, &ranked, |ui, (index, hit)| {
                    let entry = &entries[*index];
                    let tag = Some(entry.group.as_str());
                    let hit = Some(hit);
                    match &entry.source {
                        Source::Managed(managed) => {
                            let doc = catalog.flag(managed.name);
                            if let Some(owner) = flags::owner_of(managed.name, ini) {
                                let inherited = std::env::var_os(managed.name)
                                    .is_some_and(|value| !value.is_empty());
                                open_game_setting = pointer_row(
                                    ui,
                                    managed.name,
                                    &owner,
                                    Some(flags::automatic_text(
                                        managed.name,
                                        &automatic,
                                        inherited,
                                    )),
                                    description_of(doc, Some(managed)),
                                    hit,
                                    tag,
                                )
                                .or(open_game_setting.take());
                            } else {
                                save |= flag_row(
                                    ui,
                                    managed.name,
                                    doc,
                                    Some(managed),
                                    settings,
                                    &automatic,
                                    hit,
                                    tag,
                                );
                            }
                        }
                        Source::Doc(flag) => {
                            if let Some(owner) = flags::owner_of(&flag.name, ini) {
                                open_game_setting = pointer_row(
                                    ui,
                                    &flag.name,
                                    &owner,
                                    None,
                                    flag.description_text(),
                                    hit,
                                    tag,
                                )
                                .or(open_game_setting.take());
                            } else {
                                save |= flag_row(
                                    ui,
                                    &flag.name,
                                    Some(flag),
                                    None,
                                    settings,
                                    &automatic,
                                    hit,
                                    tag,
                                );
                            }
                        }
                        Source::Custom => {
                            save |= custom_row(ui, settings, &entry.name, ini, hit, tag);
                        }
                    }
                });
            });
        }
    } else {
        // Set by the launcher.
        let managed_rows: Vec<&'static Managed> = flags::MANAGED.iter().collect();
        let meta = format!("{} flags", managed_rows.len());
        group(ui, state, "Set by the launcher", &meta, true, |ui, _| {
            rows_in(ui, &managed_rows, |ui, entry| {
                let doc = catalog.flag(entry.name);
                if let Some(owner) = flags::owner_of(entry.name, ini) {
                    let inherited =
                        std::env::var_os(entry.name).is_some_and(|value| !value.is_empty());
                    open_game_setting = pointer_row(
                        ui,
                        entry.name,
                        &owner,
                        Some(flags::automatic_text(entry.name, &automatic, inherited)),
                        description_of(doc, Some(entry)),
                        None,
                        None,
                    )
                    .or(open_game_setting.take());
                } else {
                    save |= flag_row(
                        ui,
                        entry.name,
                        doc,
                        Some(entry),
                        settings,
                        &automatic,
                        None,
                        None,
                    );
                }
            });
        });

        // larp's own sections.
        for section in &catalog.sections {
            let rows: Vec<&Flag> = section
                .flags
                .iter()
                .filter(|flag| flags::managed(&flag.name).is_none())
                .collect();
            if rows.is_empty() {
                continue;
            }
            let meta = format!("{} flags", rows.len());
            group(ui, state, &section.title, &meta, false, |ui, _| {
                rows_in(ui, &rows, |ui, flag| {
                    if let Some(owner) = flags::owner_of(&flag.name, ini) {
                        open_game_setting = pointer_row(
                            ui,
                            &flag.name,
                            &owner,
                            None,
                            flag.description_text(),
                            None,
                            None,
                        )
                        .or(open_game_setting.take());
                    } else {
                        save |= flag_row(
                            ui,
                            &flag.name,
                            Some(flag),
                            None,
                            settings,
                            &automatic,
                            None,
                            None,
                        );
                    }
                });
            });
        }

        // Your own flags: set names that the list and the launcher do not know.
        let any = !custom_all.is_empty();
        let meta = format!("{} flags", custom_all.len());
        group(ui, state, "Your own flags", &meta, any, |ui, state| {
            small(
                ui,
                "Switches larp has that are not in its list: a name and a value.",
                Tone::Muted,
            );
            rows_in(ui, &custom_all, |ui, name| {
                save |= custom_row(ui, settings, name, ini, None, None);
            });
            if any {
                style::divider(ui);
            }
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut state.new_name)
                        .hint_text("LARP_NAME")
                        .font(egui::TextStyle::Monospace)
                        .margin(egui::Margin::symmetric(10, 7))
                        .desired_width(210.0),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut state.new_value)
                        .hint_text("value")
                        .margin(egui::Margin::symmetric(10, 7))
                        .desired_width(140.0),
                );
                if style::primary_button(ui, "Add a flag").clicked() {
                    match flags::add_custom(settings, &state.new_name, &state.new_value, ini) {
                        Ok(()) => {
                            state.new_name.clear();
                            state.new_value.clear();
                            state.add_error = None;
                            save = true;
                        }
                        Err(why) => state.add_error = Some(why),
                    }
                }
            });
            if let Some(why) = &state.add_error {
                small(ui, why.clone(), Tone::Bad);
            }
        });
    }

    if state.confirm_reset {
        let mut decision = None;
        style::modal(ui.ctx(), egui::Id::unique("larp-flags-reset"), |ui| {
            style::modal_title(ui, "Reset flags to defaults");
            ui.add(egui::Label::new(RESET_TEXT).wrap());
            style::modal_buttons(ui, |ui| {
                if style::danger_button(ui, "Reset").clicked() {
                    decision = Some(true);
                }
                if style::secondary_button(ui, "Cancel").clicked() {
                    decision = Some(false);
                }
            });
        });
        match decision {
            Some(true) => {
                save |= flags::reset(settings);
                state.confirm_reset = false;
            }
            Some(false) => state.confirm_reset = false,
            None => {}
        }
    }
    FlagsOutput {
        save,
        open_game_setting,
    }
}

#[cfg(test)]
mod tests {
    use super::super::larp_ini::tests::fixture;
    use super::*;
    use crate::larp_flags::{bundled_for, parse};

    fn texts(ui_fn: impl FnMut(&mut egui::Ui)) -> Vec<String> {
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
        let mut ui_fn = ui_fn;
        let mut output = egui::FullOutput::default();
        for _ in 0..3 {
            output = ctx.run_ui(egui::RawInput::default(), |ui| ui_fn(ui));
            output.textures_delta.clear();
        }
        let mut lines = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut lines);
        }
        lines
    }

    fn drawn(state: &mut FlagsState, settings: &mut Settings) -> Vec<String> {
        texts(|ui| {
            flags_tab(ui, state, settings, None);
        })
    }

    #[test]
    fn the_filter_matches_names_and_descriptions_in_any_case() {
        assert!(flag_matches(
            "LARP_FG_BACKEND",
            "Backend of frame generation",
            ""
        ));
        assert!(flag_matches(
            "LARP_FG_BACKEND",
            "Backend of frame generation",
            "fg_backend"
        ));
        assert!(flag_matches(
            "LARP_FG_BACKEND",
            "Backend of frame generation",
            "BACKEND frame"
        ));
        assert!(!flag_matches(
            "LARP_FG_BACKEND",
            "Backend of frame generation",
            "hdr"
        ));
    }

    #[test]
    fn rows_say_what_default_means_and_what_the_state_is() {
        let sections = parse(flags::BUNDLED_STANDARD);
        let controls = sections
            .iter()
            .flat_map(|s| s.flags.iter())
            .find(|f| f.name == "LARP_CONTROLS")
            .expect("a flag");
        assert_eq!(default_label(Some(controls), false), "Default (auto)");
        assert_eq!(default_label(Some(controls), true), "Default (automatic)");
        assert_eq!(default_label(None, false), "Default");
        assert_eq!(
            state_label(&FlagState::Default, "Default (auto)"),
            "Default (auto)"
        );
        assert_eq!(state_label(&FlagState::Value("mnk".into()), "x"), "mnk");
        assert_eq!(state_label(&FlagState::Off, "x"), "Off (not passed)");
        // A managed switch the list lacks gets the launcher's hint and note.
        let wave = flags::managed("LARP_HOST_MAX_WAVE");
        assert_eq!(
            control_of(None, wave),
            Control::Text {
                hint: "<lanes> (e.g. 32)".into()
            }
        );
        assert!(description_of(None, wave).contains("issue #39"));
        // One the list has too gets both texts.
        let display = flags::managed("LARP_DISPLAY_MODE");
        let doc = sections
            .iter()
            .flat_map(|s| s.flags.iter())
            .find(|f| f.name == "LARP_DISPLAY_MODE")
            .expect("in the list");
        let text = description_of(Some(doc), display);
        assert!(
            text.starts_with("From Display on the Launch tab."),
            "{text}"
        );
        assert!(text.contains("larp's note: Enters borderless"), "{text}");
        // The documentation's own control is the one the row uses.
        assert_eq!(control_of(Some(doc), display), doc.control());
        // Unknown names are free text.
        assert_eq!(
            control_of(None, None),
            Control::Text {
                hint: "value".into()
            }
        );
        assert!(description_of(None, None).contains("Not in larp's list"));
    }

    #[test]
    fn the_page_shows_the_intro_the_source_the_groups_and_the_reset() {
        let mut state = FlagsState::default();
        let mut settings = Settings::default();
        let lines = drawn(&mut state, &mut settings);
        assert!(lines.iter().any(|l| l == INTRO), "{lines:?}");
        assert!(
            lines
                .iter()
                .any(|l| l == "List: bundled list (larp v1.2.4)"),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|l| l == "0 changed from default"),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|l| l == "Reset flags to defaults"),
            "{lines:?}"
        );
        for group in [
            "Set by the launcher",
            "Input, Mouse & DualSense",
            "Display, HDR, Upscaling & Frame Generation",
            "Mods, AMD Workarounds, Performance & Diagnostics",
            "Your own flags",
        ] {
            assert!(
                lines.iter().any(|l| *l == group.to_uppercase()),
                "{group}: {lines:?}"
            );
        }
        // The launcher's group is open: its rows show, with the automatic
        // value; the documentation's groups are closed.
        assert!(lines.iter().any(|l| l == "LARP_HOST_MAX_WAVE"), "{lines:?}");
        assert!(lines.iter().any(|l| l == "LARP_DISPLAY_MODE"), "{lines:?}");
        assert!(
            lines.iter().any(|l| l.starts_with("Automatic: ")),
            "{lines:?}"
        );
        assert!(lines.iter().any(|l| l.contains("issue #39")), "{lines:?}");
        assert!(
            !lines.iter().any(|l| l == "LARP_CONTROLS"),
            "closed group: {lines:?}"
        );
    }

    #[test]
    fn a_search_gives_one_ranked_list_with_group_tags_and_a_count() {
        let mut state = FlagsState {
            filter: "pipeline".into(),
            ..Default::default()
        };
        let mut settings = Settings::default();
        let lines = drawn(&mut state, &mut settings);
        assert!(
            lines.iter().any(|l| l == "LARP_PIPELINE_WAIT_MS"),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|l| l == "larp default: 0 (off)"),
            "{lines:?}"
        );
        // The row carries its group's name as a tag; the groups themselves
        // (collapsible cards) are gone.
        assert!(
            lines
                .iter()
                .any(|l| l == "Mods, AMD Workarounds, Performance & Diagnostics"),
            "{lines:?}"
        );
        assert!(
            !lines
                .iter()
                .any(|l| l == "MODS, AMD WORKAROUNDS, PERFORMANCE & DIAGNOSTICS"),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.ends_with(" results") || l == "1 result"),
            "the count: {lines:?}"
        );
        assert!(!lines.iter().any(|l| l == "YOUR OWN FLAGS"), "{lines:?}");
        state.filter = "zzz-nothing".into();
        let lines = drawn(&mut state, &mut settings);
        assert!(
            lines.iter().any(|l| l == "No flags match 'zzz-nothing'"),
            "{lines:?}"
        );
    }

    #[test]
    fn a_fuzzy_search_finds_a_flag_by_its_letters_and_by_a_typo() {
        let mut settings = Settings::default();
        let mut by_letters = FlagsState {
            filter: "pipwait".into(),
            ..Default::default()
        };
        let lines = drawn(&mut by_letters, &mut settings);
        assert!(
            lines.iter().any(|l| l == "LARP_PIPELINE_WAIT_MS"),
            "{lines:?}"
        );
        let mut typo = FlagsState {
            filter: "pipelin".into(),
            ..Default::default()
        };
        let lines = drawn(&mut typo, &mut settings);
        assert!(
            lines.iter().any(|l| l == "LARP_PIPELINE_WAIT_MS"),
            "{lines:?}"
        );
        // The best match comes first.
        let catalog = FlagsState::default().catalog();
        let mut candidates: Vec<(String, String)> = Vec::new();
        for entry in flags::MANAGED.iter() {
            candidates.push((entry.name.to_string(), String::new()));
        }
        for section in &catalog.sections {
            for flag in &section.flags {
                candidates.push((flag.name.clone(), flag.description_text()));
            }
        }
        let ranked = fuzzy::rank(
            &candidates,
            "LARP_PIPELINE_WAIT_MS",
            |(name, description)| flag_fields(name, description),
        );
        assert_eq!(candidates[ranked[0].0].0, "LARP_PIPELINE_WAIT_MS");
    }

    #[test]
    fn changed_rows_show_their_value_and_a_reset_and_own_flags_are_listed() {
        let mut state = FlagsState {
            filter: "".into(),
            ..Default::default()
        };
        let mut settings = Settings::default();
        flags::set_state(
            &mut settings,
            "LARP_HOST_MAX_WAVE",
            FlagState::Value("64".into()),
        );
        flags::set_state(&mut settings, "LARP_FSR_PATH", FlagState::Off);
        flags::add_custom(&mut settings, "LARP_BRAND_NEW", "7", None).expect("added");
        let lines = drawn(&mut state, &mut settings);
        assert!(
            lines.iter().any(|l| l == "3 changed from default"),
            "{lines:?}"
        );
        assert!(lines.iter().any(|l| l == "64"), "the value: {lines:?}");
        assert!(lines.iter().any(|l| l == "LARP_BRAND_NEW"), "{lines:?}");
        assert!(lines.iter().any(|l| l == "Remove"), "{lines:?}");
        assert!(lines.iter().any(|l| l == "Add a flag"), "{lines:?}");
        assert!(
            lines.iter().filter(|l| *l == "Reset").count() >= 2,
            "{lines:?}"
        );
    }

    #[test]
    fn the_state_looks_at_the_clone_the_saved_file_and_the_bundle_in_order() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("larp");
        std::fs::create_dir_all(&home).expect("home");
        let settings = Settings {
            larp_home: Some(home.clone()),
            ..Default::default()
        };
        let mut state = FlagsState::default();
        assert_eq!(state.catalog(), bundled_for(None), "before the first look");
        let t0 = Instant::now();
        state.refresh(&settings, t0);
        assert_eq!(state.catalog().source, bundled_for(None).source);
        // A saved list appears: found at the next look after two seconds.
        std::fs::write(
            home.join(flags::SAVED_NAME),
            "## 2. Environment Variables\n\n### G\n| Variable | Values | Default | Description |\n|---|---|---|---|\n| `LARP_FROM_FILE` | `1` | unset | d |\n",
        )
        .expect("saved");
        state.refresh(&settings, t0 + Duration::from_millis(500));
        assert_eq!(
            state.catalog().source,
            bundled_for(None).source,
            "not looked at yet"
        );
        state.refresh(&settings, t0 + Duration::from_secs(3));
        assert!(state.catalog().flag("LARP_FROM_FILE").is_some());
        assert!(!state.busy(), "a saved list needs no download");
    }

    #[test]
    fn the_automatic_values_are_what_the_launch_would_pass() {
        let mut settings = Settings::default();
        settings.larp.quiet_logs = true;
        let auto = crate::launch::larp::automatic_env(&settings);
        assert!(
            auto.iter().any(|(k, v)| k == "LARP_LOG" && v == "warn"),
            "{auto:?}"
        );
        assert!(
            auto.iter().any(|(k, _)| k == "LARP_DISPLAY_MODE"),
            "{auto:?}"
        );
        // The user's own flags are not part of it.
        flags::set_state(&mut settings, "LARP_LOG", FlagState::Value("debug".into()));
        let auto = crate::launch::larp::automatic_env(&settings);
        assert!(
            auto.iter().any(|(k, v)| k == "LARP_LOG" && v == "warn"),
            "{auto:?}"
        );
    }

    fn drawn_with(
        state: &mut FlagsState,
        settings: &mut Settings,
        ini: Option<&LarpIni>,
    ) -> Vec<String> {
        texts(|ui| {
            flags_tab(ui, state, settings, ini);
        })
    }

    #[test]
    fn the_display_mode_and_log_level_are_read_only_pointers_to_the_launch_tab() {
        let mut state = FlagsState::default();
        let mut settings = Settings::default();
        let lines = drawn(&mut state, &mut settings);
        assert!(lines.iter().any(|l| l == "LARP_DISPLAY_MODE"), "{lines:?}");
        assert!(
            lines.iter().any(|l| l == "Set on the Launch tab › Display"),
            "{lines:?}"
        );
        assert!(lines.iter().any(|l| l == "LARP_LOG"), "{lines:?}");
        assert!(
            lines
                .iter()
                .any(|l| l == "Set on the Launch tab › Quiet logs"),
            "{lines:?}"
        );
        // They still say what the launcher passes, but offer no override and
        // no Off; the six that can be overridden do (five path/wave rows from
        // the launcher and LARP_SHADER_REPLACE).
        assert!(
            lines.iter().any(|l| l.starts_with("Automatic: borderless")),
            "{lines:?}"
        );
        assert_eq!(lines.iter().filter(|l| *l == "Off").count(), 6, "{lines:?}");
        // No "Open" button for a Launch tab pointer (it only jumps to Game settings).
        assert!(!lines.iter().any(|l| l == "Open"), "{lines:?}");
    }

    #[test]
    fn a_documented_flag_that_is_a_game_setting_is_a_pointer_not_a_row() {
        let mut state = FlagsState {
            filter: "exposure".into(),
            ..Default::default()
        };
        let mut settings = Settings::default();
        // No settings.ini yet: the fallback names.
        let lines = drawn(&mut state, &mut settings);
        assert!(lines.iter().any(|l| l == "LARP_EXPOSURE"), "{lines:?}");
        assert!(
            lines.iter().any(|l| l == "Set in Game settings › Exposure"),
            "{lines:?}"
        );
        assert!(lines.iter().any(|l| l == "Open"), "{lines:?}");
        // The filter also finds two ordinary rows of the list
        // (LARP_FSR_AUTO_EXPOSURE, LARP_FSR_PRE_EXPOSURE); LARP_EXPOSURE has
        // none of its own.
        let defaults = |lines: &[String]| {
            lines
                .iter()
                .filter(|l| l.starts_with("larp default:"))
                .count()
        };
        assert_eq!(defaults(&lines), 2, "no row: {lines:?}");
        // The loaded settings.ini decides when there is one: this one has no
        // Exposure option, so the flag is an ordinary row again.
        let ini = LarpIni::parse(&fixture("\n"));
        let mut state = FlagsState {
            filter: "exposure".into(),
            ..Default::default()
        };
        let lines = drawn_with(&mut state, &mut settings, Some(&ini));
        assert!(lines.iter().any(|l| l == "LARP_EXPOSURE"), "{lines:?}");
        assert!(
            !lines.iter().any(|l| l.starts_with("Set in Game settings")),
            "{lines:?}"
        );
        assert_eq!(defaults(&lines), 3, "a row of its own now: {lines:?}");
    }

    #[test]
    fn a_stored_duplicate_is_listed_with_a_warning_and_a_remove_button() {
        let mut state = FlagsState::default();
        let mut settings = Settings::default();
        settings
            .larp_flags
            .insert("LARP_TEXTURE_DETAIL".into(), "full".into());
        settings.larp_flags_off.insert("LARP_DISPLAY_MODE".into());
        let lines = drawn(&mut state, &mut settings);
        assert!(
            lines.iter().any(|l| l == "0 changed from default"),
            "none applied: {lines:?}"
        );
        assert!(
            lines.iter().any(|l| l
                == "Not applied: LARP_TEXTURE_DETAIL is the Texture detail setting: change it in Game settings (or Textures on the Launch tab)"),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|l| l
                == "Not applied: LARP_DISPLAY_MODE is set by Display on the Launch tab: change it there"),
            "{lines:?}"
        );
        assert_eq!(
            lines.iter().filter(|l| *l == "Remove").count(),
            2,
            "{lines:?}"
        );
        // The page can still reset them (the button is on).
        assert!(lines.iter().any(|l| l == "Reset flags to defaults"));
    }
}
