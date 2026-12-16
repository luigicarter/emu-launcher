//! larp's `LARP_*` switches as the launcher's Flags page shows them: the list
//! (parsed from larp's own documentation, `docs/environment-variables.md`),
//! where that list comes from, which switches the launcher sets itself, and
//! the user's own values for them. No drawing here (see
//! [`crate::settings::larp_flags_tab`]); the launch applies the user's flags
//! in [`crate::launch::larp`].
//!
//! Two lists are bundled, one per build, in `assets/`: larp's documentation
//! at tag v1.2.4, the standard (NVIDIA) build
//! (<https://raw.githubusercontent.com/larpcity/larp/v1.2.4/docs/environment-variables.md>,
//! `larp-environment-variables-v1.2.4.md`), and at tag v1.2.4-amd, the AMD
//! build
//! (<https://raw.githubusercontent.com/larpcity/larp/v1.2.4-amd/docs/environment-variables.md>,
//! `larp-environment-variables-v1.2.4-amd.md`). Both are copied verbatim, as
//! served; larp is GPL-3.0-or-later, and so is this launcher.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::larp_release as release;
use crate::settings::Settings;
use crate::settings::larp_ini::LarpIni;

/// larp's documentation of its switches for the standard (NVIDIA) build, at
/// the tag [`BUNDLED_STANDARD_TAG`].
pub const BUNDLED_STANDARD: &str = include_str!("../assets/larp-environment-variables-v1.2.4.md");
/// The tag [`BUNDLED_STANDARD`] is from.
pub const BUNDLED_STANDARD_TAG: &str = "v1.2.4";
/// larp's documentation of its switches for the AMD build, at the tag
/// [`BUNDLED_AMD_TAG`].
pub const BUNDLED_AMD: &str = include_str!("../assets/larp-environment-variables-v1.2.4-amd.md");
/// The tag [`BUNDLED_AMD`] is from.
pub const BUNDLED_AMD_TAG: &str = "v1.2.4-amd";
/// The file the launcher saves a release's documentation in, in larp's home.
pub const SAVED_NAME: &str = ".emu-launcher-flags.md";
/// The documentation's path inside larp's source repository.
pub const DOC_PATH: &str = "docs/environment-variables.md";

/// Where larp's documentation for a tag is on GitHub (raw).
pub fn doc_url(tag: &str) -> String {
    format!("https://raw.githubusercontent.com/larpcity/larp/{tag}/{DOC_PATH}")
}

/// Where larp's documentation for a tag is on git.larpcity.xyz (raw): the
/// place a release is published first.
pub fn larpcity_doc_url(tag: &str) -> String {
    format!("https://git.larpcity.xyz/larpcity/larp/raw/tag/{tag}/{DOC_PATH}")
}

/// Where larp's documentation for a tag is on git.gtahub.st (raw mirror).
pub fn gtahub_doc_url(tag: &str) -> String {
    format!("https://git.gtahub.st/github/git.larpcity.xyz--larpcity--larp/raw/tag/{tag}/{DOC_PATH}")
}

// ---------------------------------------------------------------------------
// Names.

/// Whether `name` is a `LARP_*` variable name: `LARP_` and then capital
/// letters, digits and underscores (at least one).
pub fn valid_name(name: &str) -> bool {
    name.strip_prefix("LARP_").is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
    })
}

// ---------------------------------------------------------------------------
// The list.

/// One switch of larp's documentation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flag {
    pub name: String,
    /// The Values cell as written (markdown).
    pub values: String,
    /// The Default cell as written.
    pub default: String,
    /// The Description cell as written.
    pub description: String,
}

/// How a switch is edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Control {
    /// One of these literal values.
    Choices(Vec<String>),
    /// Any text; `hint` says what is expected (the Values cell, as text).
    Text { hint: String },
}

impl Flag {
    /// Choices when the Values cell is only literal values, else free text.
    pub fn control(&self) -> Control {
        match choices_of(&self.values) {
            Some(choices) => Control::Choices(choices),
            None => Control::Text {
                hint: plain(&self.values),
            },
        }
    }

    /// The default as plain text.
    pub fn default_text(&self) -> String {
        plain(&self.default)
    }

    /// The description as plain text.
    pub fn description_text(&self) -> String {
        plain(&self.description)
    }
}

/// A heading of the documentation and its switches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub title: String,
    pub flags: Vec<Flag>,
}

/// Splits a markdown table row into its cells: on `|` that is not escaped
/// (`\|` is a literal bar). The empty cells outside the row's first and last
/// bar are dropped.
pub fn split_cells(line: &str) -> Vec<String> {
    let line = line.trim();
    let mut cells = vec![String::new()];
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                chars.next();
                cells.last_mut().expect("a cell").push('|');
            }
            '|' => cells.push(String::new()),
            other => cells.last_mut().expect("a cell").push(other),
        }
    }
    if line.starts_with('|') {
        cells.remove(0);
    }
    if line.ends_with('|') && !line.ends_with("\\|") {
        cells.pop();
    }
    cells
        .into_iter()
        .map(|cell| cell.trim().to_string())
        .collect()
}

/// Markdown as plain text: no backticks and no bold marks.
pub fn plain(text: &str) -> String {
    text.replace('`', "").replace("**", "").trim().to_string()
}

/// The literal values a Values cell lists, when it lists only those: code
/// spans (`` `auto`, `mnk`, `pad` ``) separated by commas, slashes, "or" or
/// "and"; `` `0` to disable `` gives `0`; "set / unset" gives `1`. A cell with
/// anything else around its spans, or with a placeholder (`<ms>`, a range
/// `24..500`), is free text (`None`).
pub fn choices_of(values: &str) -> Option<Vec<String>> {
    let cell = values.trim();
    if cell.to_lowercase().replace(' ', "") == "set/unset" {
        return Some(vec!["1".to_string()]);
    }
    let parts: Vec<&str> = cell.split('`').collect();
    if parts.len() < 3 || parts.len().is_multiple_of(2) {
        return None;
    }
    let tokens: Vec<String> = parts
        .iter()
        .skip(1)
        .step_by(2)
        .map(|token| token.trim().to_string())
        .collect();
    let rest = parts
        .iter()
        .step_by(2)
        .copied()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
        .replace([',', '/'], " ");
    let words: Vec<&str> = rest
        .split_whitespace()
        .filter(|word| *word != "or" && *word != "and")
        .collect();
    let literal = |token: &String| {
        !token.is_empty()
            && !token.starts_with('<')
            && !token.starts_with('#')
            && !token.contains("..")
            && !token.contains(char::is_whitespace)
    };
    if !tokens.iter().all(literal) {
        return None;
    }
    match words.as_slice() {
        [] => {
            let mut seen = Vec::new();
            for token in tokens {
                if !seen.contains(&token) {
                    seen.push(token);
                }
            }
            Some(seen)
        }
        ["to", "disable"] | ["to", "skip"] => Some(vec![tokens[0].clone()]),
        _ => None,
    }
}

/// The switches of a copy of larp's documentation: the `### ` sections after
/// its `## 2.` heading, each a table whose rows start with a backticked
/// `LARP_*` name. (The CLI table before it is ignored.)
pub fn parse(doc: &str) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    let mut in_variables = false;
    for line in doc.lines() {
        let trimmed = line.trim();
        if let Some(heading) = trimmed.strip_prefix("## ") {
            in_variables = heading.trim_start().starts_with("2.");
            continue;
        }
        if !in_variables {
            continue;
        }
        if let Some(title) = trimmed.strip_prefix("### ") {
            sections.push(Section {
                title: title.trim().to_string(),
                flags: Vec::new(),
            });
            continue;
        }
        if !trimmed.starts_with('|') {
            continue;
        }
        let cells = split_cells(trimmed);
        if cells.len() < 4 {
            continue;
        }
        let name = cells[0].replace('`', "");
        if !valid_name(name.trim()) {
            continue;
        }
        if let Some(section) = sections.last_mut() {
            section.flags.push(Flag {
                name: name.trim().to_string(),
                values: cells[1].clone(),
                default: cells[2].clone(),
                description: cells[3].clone(),
            });
        }
    }
    sections.retain(|section| !section.flags.is_empty());
    sections
}

// ---------------------------------------------------------------------------
// Where the list comes from.

/// The list the page shows and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Catalog {
    pub sections: Vec<Section>,
    /// "larp's docs for v1.2.4-amd", "bundled list (larp v1.2.4)", …
    pub source: String,
}

impl Catalog {
    /// A switch by name.
    pub fn flag(&self, name: &str) -> Option<&Flag> {
        self.sections
            .iter()
            .flat_map(|section| section.flags.iter())
            .find(|flag| flag.name == name)
    }

    /// How many switches the list has.
    pub fn count(&self) -> usize {
        self.sections
            .iter()
            .map(|section| section.flags.len())
            .sum()
    }
}

/// The list bundled in the launcher for a build: the AMD build's for
/// [`release::Flavor::Amd`], the standard (NVIDIA) build's for
/// [`release::Flavor::Standard`], for [`release::Flavor::Arc`] (no list of its
/// own is bundled; the saved copy of its release's documentation replaces it
/// after the first install) and when the build is not known.
pub fn bundled_for(flavor: Option<release::Flavor>) -> Catalog {
    let (doc, tag) = match flavor {
        Some(release::Flavor::Amd) => (BUNDLED_AMD, BUNDLED_AMD_TAG),
        Some(release::Flavor::Standard | release::Flavor::Arc) | None => {
            (BUNDLED_STANDARD, BUNDLED_STANDARD_TAG)
        }
    };
    Catalog {
        sections: parse(doc),
        source: format!("bundled list (larp {tag})"),
    }
}

/// The list to show, in this order: the documentation of a source clone
/// (`<repo>\docs\environment-variables.md`), the copy the launcher saved in
/// larp's home for the installed release, the bundled list of the installed
/// build (the standard one when none is known). A file that is not there or
/// has no switches in it is skipped.
pub fn catalog_for(repo: Option<&Path>, home: &Path) -> Catalog {
    let parsed = |path: &Path| {
        let sections = parse(&std::fs::read_to_string(path).ok()?);
        (!sections.is_empty()).then_some(sections)
    };
    if let Some(repo) = repo
        && let Some(sections) = parsed(&repo.join("docs").join("environment-variables.md"))
    {
        return Catalog {
            sections,
            source: "larp's docs (your source clone)".to_string(),
        };
    }
    if let Some(sections) = parsed(&home.join(SAVED_NAME)) {
        let source = match release::read_installed(home) {
            Some(installed) => format!("larp's docs for {}", installed.tag),
            None => "larp's docs (saved by the launcher)".to_string(),
        };
        return Catalog { sections, source };
    }
    bundled_for(release::read_installed(home).map(|installed| installed.build))
}

/// A release tag as it may be put in a URL (letters, digits, `.`, `-`, `_`).
fn safe_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// Tries `git.larpcity.xyz`, then `git.gtahub.st`, then `GitHub` for `tag`'s
/// documentation, joining failure messages with `"; "`.
fn fetch_doc_with(
    tag: &str,
    fetch: &dyn Fn(release::Source, &str) -> Result<String, String>,
) -> Result<String, String> {
    let mut errors = Vec::new();
    for (source, url) in [
        (release::Source::LarpCity, larpcity_doc_url(tag)),
        (release::Source::GtaHub, gtahub_doc_url(tag)),
        (release::Source::GitHub, doc_url(tag)),
    ] {
        match fetch(source, &url) {
            Ok(text) => return Ok(text),
            Err(error) => errors.push(error),
        }
    }
    Err(errors.join("; "))
}

/// Downloads larp's documentation for `tag` from `git.larpcity.xyz`, falling
/// back to `git.gtahub.st` and then `GitHub`; all failing says why for each.
/// (Never on the network in the unit tests.)
pub fn fetch_doc(tag: &str) -> Result<String, String> {
    // (The real-update test run by hand names its folder in this variable.)
    if cfg!(test) && std::env::var_os("EMU_LAUNCHER_E2E_HOME").is_none() {
        return Err("no network in the unit tests".to_string());
    }
    if !safe_tag(tag) {
        return Err(format!("{tag} is not a release tag"));
    }
    fetch_doc_with(tag, &fetch_doc_from)
}

/// The text at `url`, which is on `source`; a failure names the source.
fn fetch_doc_from(source: release::Source, url: &str) -> Result<String, String> {
    let agent = release::agent(Duration::from_secs(30));
    let mut response = agent
        .get(url)
        .header("User-Agent", release::user_agent())
        .call()
        .map_err(|error| format!("could not reach {}: {error}", source.label()))?;
    let code = response.status().as_u16();
    if code != 200 {
        return Err(format!(
            "{} answered with HTTP {code} for {url}",
            source.label()
        ));
    }
    response
        .body_mut()
        .read_to_string()
        .map_err(|error| format!("could not read the answer from {}: {error}", source.label()))
}

/// Saves a copy of the documentation in `home` as [`SAVED_NAME`] (through a
/// temporary file), when it holds at least a few switches. Returns how many.
pub fn save_doc(home: &Path, doc: &str) -> Result<usize, String> {
    let count: usize = parse(doc).iter().map(|section| section.flags.len()).sum();
    if count < 10 {
        return Err(format!(
            "the document lists only {count} switches; not saved"
        ));
    }
    std::fs::create_dir_all(home).map_err(|error| format!("{}: {error}", home.display()))?;
    let target = home.join(SAVED_NAME);
    let temp = home.join(format!("{SAVED_NAME}.part"));
    std::fs::write(&temp, doc).map_err(|error| format!("{}: {error}", temp.display()))?;
    std::fs::rename(&temp, &target).map_err(|error| {
        let _ = std::fs::remove_file(&temp);
        format!("{}: {error}", target.display())
    })?;
    Ok(count)
}

/// Fetches the documentation for `tag` with `fetch` and saves it in `home`.
pub fn fetch_and_save(
    home: &Path,
    tag: &str,
    fetch: &dyn Fn(&str) -> Result<String, String>,
) -> Result<usize, String> {
    save_doc(home, &fetch(tag)?)
}

/// After an install, update or switch: saves larp's documentation for the new
/// tag in the home. A failure is only logged (the bundled list stays as the
/// fallback).
pub fn refresh_saved_doc(home: &Path, tag: &str, log: &mut dyn FnMut(&str)) {
    match fetch_and_save(home, tag, &fetch_doc) {
        Ok(count) => log(&format!(
            "saved larp's list of {count} LARP_* switches for {tag} ({SAVED_NAME})"
        )),
        Err(why) => log(&format!(
            "could not save larp's list of switches ({why}); the bundled list is used"
        )),
    }
}

/// Whether the Flags page should fetch the list for the installed release in
/// the background: a package install (a larp.exe in `bin\` of `home`) with a
/// known tag and no saved list. Returns the tag.
pub fn wants_fetch(home: &Path) -> Option<String> {
    if home.join(SAVED_NAME).is_file() || !home.join("bin").join("larp.exe").is_file() {
        return None;
    }
    release::read_installed(home)
        .map(|installed| installed.tag)
        .filter(|tag| safe_tag(tag))
}

// ---------------------------------------------------------------------------
// The switches the launcher sets itself.

/// A switch the launcher computes for each launch.
pub struct Managed {
    pub name: &'static str,
    /// What the launcher does with it.
    pub summary: &'static str,
    /// What to type for it, when the documentation does not say.
    pub hint: &'static str,
}

impl Managed {
    /// Where this switch is really set, when it is another setting of the
    /// launcher (it is then no flag to override).
    pub fn pointer(&self) -> Option<&'static str> {
        launcher_row(self.name)
    }
}

/// The switches the launcher sets itself, in the order the page lists them.
pub const MANAGED: [Managed; 8] = [
    Managed {
        name: "LARP_HOST_MAX_WAVE",
        summary: "The AMD build's faces and water fix (larp issue #39): limits the shader wave size to 32 lanes. Only larp's AMD build reads it, within the card's range; it is not passed with the standard (NVIDIA) build, which reads the card's wave size itself. Changing it recompiles larp's shaders once.",
        hint: "<lanes> (e.g. 32)",
    },
    Managed {
        name: "LARP_DISPLAY_MODE",
        summary: "From Display on the Launch tab.",
        hint: "windowed or borderless (larp has no exclusive fullscreen)",
    },
    Managed {
        name: "LARP_LOG",
        summary: "warn when Quiet logs is ticked on the Launch tab; otherwise not passed.",
        hint: "a log level (e.g. warn)",
    },
    Managed {
        name: "LARP_FSR_PATH",
        summary: "AMD's FidelityFX folder (bin\\fsr of the package), passed when the loader is there.",
        hint: "<folder>",
    },
    Managed {
        name: "LARP_DLSS_PATH",
        summary: "NVIDIA's DLSS folder (bin\\dlss of the package), passed when nvngx_dlss.dll is there.",
        hint: "<folder>",
    },
    Managed {
        name: "LARP_CACHE_DIR",
        summary: "A package install keeps larp's cache in its own cache folder.",
        hint: "<folder>",
    },
    Managed {
        name: "LARP_DATA_DIR",
        summary: r"larp's standard save folder (AppData\Local\larp\data), shared by every larp build and translation layer.",
        hint: "<folder>",
    },
    Managed {
        name: "LARP_SHADER_REPLACE",
        summary: "The replacement shaders folder, passed when larp would not find it itself.",
        hint: "<folder>",
    },
];

/// The managed entry of a name.
pub fn managed(name: &str) -> Option<&'static Managed> {
    MANAGED.iter().find(|entry| entry.name == name)
}

/// What a launch would pass for `name` on its own: `automatic` is the
/// environment [`crate::launch::larp::automatic_env`] computed; `inherited`
/// whether the launcher's own environment sets the variable.
pub fn automatic_text(name: &str, automatic: &[(String, String)], inherited: bool) -> String {
    match automatic.iter().find(|(key, _)| key == name) {
        Some((_, value)) => format!("Automatic: {value}"),
        None if inherited => {
            "Automatic: not passed (your own environment sets it, and larp gets that)".to_string()
        }
        None => "Automatic: not passed".to_string(),
    }
}

// ---------------------------------------------------------------------------
// Switches that are really another setting.

/// The ten environment variables settings.ini of larp v1.1.2-amd names ("LARP_X
/// wins over it"), with the option each belongs to: the names used while
/// there is no settings.ini to read them from.
pub const INI_ENV_FALLBACK: [(&str, &str); 10] = [
    ("LARP_RESOLUTION", "Resolution"),
    ("LARP_FRAME_RATE", "Frame-rate cap"),
    ("LARP_UPSCALER", "Upscaler"),
    ("LARP_UPSCALER_SCALE", "Upscaler mode"),
    ("LARP_SHARPENING", "Sharpening"),
    ("LARP_EXPOSURE", "Exposure"),
    ("LARP_FRAME_GENERATION", "Frame generation"),
    ("LARP_FRAME_GENERATOR", "Frame generator"),
    ("LARP_REFLEX", "NVIDIA Reflex"),
    ("LARP_TEXTURE_DETAIL", "Texture detail"),
];

/// The switches the Launch tab sets, with the row that does.
fn launcher_row(name: &str) -> Option<&'static str> {
    match name {
        "LARP_DISPLAY_MODE" => Some("Display"),
        "LARP_LOG" => Some("Quiet logs"),
        _ => None,
    }
}

/// The Launch tab row that edits the same setting as a settings.ini option's
/// variable, where there is one.
fn launch_row_of(name: &str) -> Option<&'static str> {
    match name {
        "LARP_FRAME_RATE" => Some("FPS cap"),
        "LARP_UPSCALER" => Some("Upscaler"),
        "LARP_UPSCALER_SCALE" => Some("Upscaler quality"),
        "LARP_FRAME_GENERATION" => Some("Frame generation"),
        "LARP_REFLEX" => Some("Reflex"),
        "LARP_TEXTURE_DETAIL" => Some("Textures"),
        _ => None,
    }
}

/// Where a switch that is not a flag is set instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Owner {
    /// An option of larp's settings.ini (Game settings), by its label.
    GameSetting {
        label: String,
        /// The Launch tab row that edits it too.
        launch_row: Option<&'static str>,
    },
    /// A row of the Launch tab.
    Launcher { row: &'static str },
}

impl Owner {
    /// The read-only line the Flags page shows in place of a control.
    pub fn pointer(&self) -> String {
        match self {
            Owner::GameSetting { label, .. } => format!("Set in Game settings › {label}"),
            Owner::Launcher { row } => format!("Set on the Launch tab › {row}"),
        }
    }

    /// Why "Add a flag" refuses the name.
    pub fn refusal(&self, name: &str) -> String {
        match self {
            Owner::GameSetting { label, launch_row } => {
                let also = match launch_row {
                    Some(row) => format!(" (or {row} on the Launch tab)"),
                    None => String::new(),
                };
                format!("{name} is the {label} setting: change it in Game settings{also}")
            }
            Owner::Launcher { row } => {
                format!("{name} is set by {row} on the Launch tab: change it there")
            }
        }
    }
}

/// Where `name` is set instead of as a flag, when it is: a row of the Launch
/// tab, or an option of settings.ini (its variable is named in the file, so
/// setting it would lock that option). `ini` is the file as loaded; without
/// one the names of larp v1.1.2-amd are used.
pub fn owner_of(name: &str, ini: Option<&LarpIni>) -> Option<Owner> {
    if let Some(row) = launcher_row(name) {
        return Some(Owner::Launcher { row });
    }
    let label = match ini {
        Some(ini) => ini
            .options()
            .iter()
            .find(|option| option.env.as_deref() == Some(name))
            .map(|option| option.label.clone()),
        None => INI_ENV_FALLBACK
            .iter()
            .find(|(env, _)| *env == name)
            .map(|(_, label)| label.to_string()),
    }?;
    Some(Owner::GameSetting {
        label,
        launch_row: launch_row_of(name),
    })
}

// ---------------------------------------------------------------------------
// The user's flags.

/// What the user chose for one switch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlagState {
    /// Nothing: larp's default, or what the launcher works out.
    Default,
    /// This value.
    Value(String),
    /// Do not pass it at all.
    Off,
}

/// The user's choice for `name`.
pub fn state_of(settings: &Settings, name: &str) -> FlagState {
    if settings.larp_flags_off.contains(name) {
        FlagState::Off
    } else if let Some(value) = settings.larp_flags.get(name) {
        FlagState::Value(value.clone())
    } else {
        FlagState::Default
    }
}

/// Sets the user's choice for `name` (an empty value is the default).
/// Returns whether anything changed.
pub fn set_state(settings: &mut Settings, name: &str, state: FlagState) -> bool {
    let before = state_of(settings, name);
    // Typed text is kept as typed (a space can come mid-edit); the launch
    // trims it. Nothing but blanks is the default.
    let state = match state {
        FlagState::Value(value) if value.trim().is_empty() => FlagState::Default,
        other => other,
    };
    settings.larp_flags.remove(name);
    settings.larp_flags_off.remove(name);
    match &state {
        FlagState::Default => {}
        FlagState::Value(value) => {
            settings.larp_flags.insert(name.to_string(), value.clone());
        }
        FlagState::Off => {
            settings.larp_flags_off.insert(name.to_string());
        }
    }
    before != state
}

/// The names the user set or turned off, sorted, once each.
pub fn set_names(settings: &Settings) -> Vec<String> {
    let mut names: Vec<String> = settings
        .larp_flags
        .keys()
        .chain(settings.larp_flags_off.iter())
        .cloned()
        .collect();
    names.sort();
    names.dedup();
    names
}

/// The names the user set that count: the ones that are really another
/// setting are not applied (see [`owner_of`]).
pub fn applied_names(settings: &Settings, ini: Option<&LarpIni>) -> Vec<String> {
    set_names(settings)
        .into_iter()
        .filter(|name| owner_of(name, ini).is_none())
        .collect()
}

/// How many switches the user changed (and the launch applies).
pub fn changed_count(settings: &Settings, ini: Option<&LarpIni>) -> usize {
    applied_names(settings, ini).len()
}

/// Forgets every flag the user set. Returns whether there was any.
pub fn reset(settings: &mut Settings) -> bool {
    let any = !set_names(settings).is_empty();
    settings.larp_flags.clear();
    settings.larp_flags_off.clear();
    any
}

/// The first line of a launch log: the flags the user set (for bug reports).
pub fn flags_line(settings: &Settings, ini: Option<&LarpIni>) -> String {
    let names = applied_names(settings, ini);
    if names.is_empty() {
        return "flags you set: none".to_string();
    }
    let parts: Vec<String> = names
        .iter()
        .map(|name| match state_of(settings, name) {
            FlagState::Off => format!("{name} off"),
            FlagState::Value(value) => format!("{name}={}", value.trim()),
            FlagState::Default => name.clone(),
        })
        .collect();
    format!("flags you set: {}", parts.join(", "))
}

/// The Launch tab's note, when the user set flags.
pub fn launch_note(settings: &Settings, ini: Option<&LarpIni>) -> Option<String> {
    match changed_count(settings, ini) {
        0 => None,
        1 => Some("1 flag set in Settings › Flags".to_string()),
        count => Some(format!("{count} flags set in Settings › Flags")),
    }
}

/// The names the "Your own flags" group lists: the ones the user set that
/// neither the list nor the launcher knows, and the ones that are really
/// another setting (stored by an older build or by hand; they are not applied
/// and the group offers to remove them).
pub fn custom_names(settings: &Settings, catalog: &Catalog, ini: Option<&LarpIni>) -> Vec<String> {
    set_names(settings)
        .into_iter()
        .filter(|name| {
            owner_of(name, ini).is_some()
                || (catalog.flag(name).is_none() && managed(name).is_none())
        })
        .collect()
}

/// Adds a flag the list does not have (an undocumented switch): a valid name
/// and a value. A name that is really another setting is refused, with where
/// to change it.
pub fn add_custom(
    settings: &mut Settings,
    name: &str,
    value: &str,
    ini: Option<&LarpIni>,
) -> Result<(), String> {
    let name = name.trim();
    if !valid_name(name) {
        return Err(
            "a name is LARP_ and capital letters, digits or _ (e.g. LARP_SOMETHING)".to_string(),
        );
    }
    if let Some(owner) = owner_of(name, ini) {
        return Err(owner.refusal(name));
    }
    if value.trim().is_empty() {
        return Err("give it a value".to_string());
    }
    set_state(settings, name, FlagState::Value(value.trim().to_string()));
    Ok(())
}

/// Where the page's list is looked for: the larp home of these settings.
pub fn home_of(settings: &Settings) -> PathBuf {
    settings.larp_install_root()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flags_of<'a>(sections: &'a [Section], title: &str) -> &'a Section {
        sections
            .iter()
            .find(|section| section.title == title)
            .unwrap_or_else(|| panic!("no section {title}"))
    }

    fn find<'a>(sections: &'a [Section], name: &str) -> &'a Flag {
        sections
            .iter()
            .flat_map(|section| section.flags.iter())
            .find(|flag| flag.name == name)
            .unwrap_or_else(|| panic!("no flag {name}"))
    }

    #[test]
    fn names_are_larp_and_capitals_digits_underscores() {
        for good in ["LARP_X", "LARP_FG_BACKEND", "LARP_SL_BUFFERS2", "LARP_A_1"] {
            assert!(valid_name(good), "{good}");
        }
        for bad in [
            "", "LARP_", "larp_x", "LARP_x", "LARP-X", "XLARP_X", "LARP_A B", "LARP_Ä", " LARP_X",
            "LARP_X=1", "PATH",
        ] {
            assert!(!valid_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn table_rows_split_on_unescaped_bars_only() {
        assert_eq!(
            split_cells("| `LARP_A` | `0`, `1` | `0` | Does a thing. |"),
            ["`LARP_A`", "`0`, `1`", "`0`", "Does a thing."]
        );
        assert_eq!(
            split_cells(r"| `x \| y` | b \| c | d |"),
            ["`x | y`", "b | c", "d"]
        );
        assert_eq!(split_cells("|---|---|"), ["---", "---"]);
        assert_eq!(split_cells("no bars"), ["no bars"]);
    }

    #[test]
    fn plain_text_drops_backticks_and_bold() {
        assert_eq!(plain("`0` to **disable**"), "0 to disable");
        assert_eq!(plain("  `auto`  "), "auto");
    }

    #[test]
    fn literal_values_are_choices_and_anything_else_is_free_text() {
        let some = |list: &[&str]| Some(list.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(
            choices_of("`auto`, `mnk`, `pad`"),
            some(&["auto", "mnk", "pad"])
        );
        assert_eq!(choices_of("`0`, `1`"), some(&["0", "1"]));
        assert_eq!(
            choices_of("`ngx`, `streamline`"),
            some(&["ngx", "streamline"])
        );
        assert_eq!(
            choices_of("`0`, `1`, `off`, `on`"),
            some(&["0", "1", "off", "on"])
        );
        assert_eq!(choices_of("`a` or `b`"), some(&["a", "b"]));
        assert_eq!(
            choices_of("`direct`, `1`, `native`"),
            some(&["direct", "1", "native"])
        );
        assert_eq!(choices_of("`0` to disable"), some(&["0"]));
        assert_eq!(choices_of("`0` to skip"), some(&["0"]));
        assert_eq!(choices_of("`0`"), some(&["0"]));
        assert_eq!(
            choices_of("`0`, `off`, `false`, `no` to disable"),
            some(&["0"]),
            "the first one switches it off"
        );
        assert_eq!(choices_of("set / unset"), some(&["1"]));
        assert_eq!(choices_of("Set / Unset"), some(&["1"]));
        // Placeholders, ranges, floats, hex and mixed prose are free text.
        for free in [
            "`<ms>` (e.g. `8`)",
            "`<path>`",
            "`<folder>`, `0`",
            "`24..500`",
            "`<Hz>` (`24..500`)",
            "`-2.0` .. `+2.0`",
            "`200..10000`",
            "float (e.g. `1.0`, `1.5`)",
            "`RRGGBB` hex or `off`",
            "`#RRGGBB`, `off`, `blue`",
            "`low`, `medium`, `high`, `max`, `<1..32>`",
            "`0`, `<1..1024>`",
            "`<hash1>,<hash2>`",
            "plain words",
            "",
            "`unbalanced",
        ] {
            assert_eq!(choices_of(free), None, "{free:?}");
        }
    }

    #[test]
    fn the_bundled_lists_parse_into_their_three_sections() {
        // (the document, its build, the rows of its three tables)
        for (doc, which, rows) in [
            (BUNDLED_STANDARD, "standard", [18, 46, 69]),
            (BUNDLED_AMD, "AMD", [18, 47, 80]),
        ] {
            let sections = parse(doc);
            let titles: Vec<&str> = sections.iter().map(|s| s.title.as_str()).collect();
            assert_eq!(
                titles,
                [
                    "Input, Mouse & DualSense",
                    "Display, HDR, Upscaling & Frame Generation",
                    "Mods, AMD Workarounds, Performance & Diagnostics",
                ],
                "{which}"
            );
            let per_section: Vec<usize> = sections.iter().map(|s| s.flags.len()).collect();
            assert!(
                per_section.iter().all(|&count| count > 10),
                "{which}: {per_section:?}"
            );
            let total: usize = per_section.iter().sum();
            assert!(total >= 100, "{which}: {total} flags");
            assert_eq!(per_section, rows, "{which}: the snapshot's three tables");
            // Every row is a LARP_ name and none is a row of the CLI table.
            for section in &sections {
                for flag in &section.flags {
                    assert!(valid_name(&flag.name), "{which}: {}", flag.name);
                    assert!(!flag.description.is_empty(), "{which}: {}", flag.name);
                    assert!(!flag.name.contains("larp.exe"), "{which}: {}", flag.name);
                }
            }
            let names: Vec<&str> = sections
                .iter()
                .flat_map(|s| s.flags.iter().map(|f| f.name.as_str()))
                .collect();
            let mut unique = names.clone();
            unique.sort();
            unique.dedup();
            assert_eq!(unique.len(), names.len(), "{which}: no flag twice");
            // The CLI table names LARP_GAME_DIR in a description; the one row
            // is the variables table's.
            assert_eq!(
                names
                    .iter()
                    .filter(|name| **name == "LARP_GAME_DIR")
                    .count(),
                1,
                "{which}: the CLI table's names are not rows"
            );
            // The choices.
            let controls = find(&sections, "LARP_CONTROLS").control();
            assert_eq!(
                controls,
                Control::Choices(vec!["auto".into(), "mnk".into(), "pad".into()]),
                "{which}"
            );
            assert_eq!(find(&sections, "LARP_CONTROLS").default_text(), "auto");
            // A cell with a parenthesised alias or prose around its spans is
            // free text, with the cell as the hint.
            assert_eq!(
                find(&sections, "LARP_FG_BACKEND").control(),
                Control::Text {
                    hint: "ngx, streamline (sl)".into()
                },
                "{which}"
            );
            assert_eq!(
                find(&sections, "LARP_PIPELINE_WAIT_MS").control(),
                Control::Text {
                    hint: "<ms> (e.g. 8)".into()
                },
                "{which}"
            );
            assert_eq!(
                find(&sections, "LARP_PIPELINE_WAIT_MS").default_text(),
                "0 (off)"
            );
            assert_eq!(
                find(&sections, "LARP_D3D12_DRED").control(),
                Control::Text {
                    hint: "0, 1 (and the other words LARP_D3D12_DEBUG takes)".into()
                },
                "{which}"
            );
            assert_eq!(
                find(&sections, "LARP_FG_PACE_MADE").control(),
                Control::Choices(vec!["0".into()]),
                "{which}"
            );
            assert_eq!(
                find(&sections, "LARP_FG_HUDLESS").control(),
                Control::Choices(vec!["0".into()]),
                "{which}"
            );
            assert_eq!(
                find(&sections, "LARP_CVV").control(),
                Control::Choices(vec!["0".into(), "1".into(), "off".into(), "on".into()]),
                "{which}"
            );
            assert!(
                matches!(
                    find(&sections, "LARP_DS_LIGHTBAR").control(),
                    Control::Text { .. }
                ),
                "{which}"
            );
            // A section's own flags.
            assert!(
                flags_of(&sections, "Input, Mouse & DualSense")
                    .flags
                    .iter()
                    .any(|f| f.name == "LARP_MOUSE_SENS"),
                "{which}"
            );
            // Descriptions keep their pipes and lose their backticks as text.
            assert!(
                !find(&sections, "LARP_CONTROLS")
                    .description_text()
                    .contains('`'),
                "{which}"
            );
        }
    }

    #[test]
    fn a_document_with_only_the_cli_table_has_no_switches() {
        let doc = "## 1. CLI\n\n| Command | Description |\n|---|---|\n| `larp.exe run \"<x>\" [--console series-x\\|series-s]` | Runs. |\n| `LARP_NOT_HERE` | x | y | z |\n";
        assert!(parse(doc).is_empty());
        assert!(parse("").is_empty());
        // A row before any ### heading is not in a section.
        assert!(parse("## 2. Env\n| `LARP_A` | `0` | `0` | d |\n").is_empty());
    }

    #[test]
    fn a_row_with_an_escaped_bar_in_its_cells_is_kept_whole() {
        let doc = "## 2. Environment Variables\n\n### Group\n| Variable | Values | Default | Description |\n|---|---|---|---|\n| `LARP_A` | `a`, `b` | `a` | One \\| two. |\n";
        let sections = parse(doc);
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].flags[0].description, "One | two.");
    }

    // -- where the list comes from -------------------------------------------

    const SMALL_DOC: &str = "## 2. Environment Variables\n\n### Group\n| Variable | Values | Default | Description |\n|---|---|---|---|\n| `LARP_ONLY_HERE` | `0`, `1` | `0` | From a file. |\n";

    #[test]
    fn the_list_comes_from_the_clone_then_the_saved_file_then_the_bundle() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let repo = dir.path().join("clone");
        let home = dir.path().join("home");
        std::fs::create_dir_all(repo.join("docs")).expect("docs");
        std::fs::create_dir_all(&home).expect("home");
        // Nothing: the bundle.
        let none = catalog_for(Some(&repo), &home);
        assert_eq!(none, bundled_for(None));
        assert_eq!(none.source, "bundled list (larp v1.2.4)");
        assert!(none.count() >= 100);
        // A saved file, with the installed tag from the marker.
        std::fs::write(home.join(SAVED_NAME), SMALL_DOC).expect("saved");
        std::fs::write(home.join("BUILD.txt"), "larp v1.1.2 [NVIDIA] - x\n").expect("build");
        let saved = catalog_for(None, &home);
        assert_eq!(saved.source, "larp's docs for v1.1.2");
        assert_eq!(saved.count(), 1);
        assert!(saved.flag("LARP_ONLY_HERE").is_some());
        // A clone's docs win over the saved file.
        std::fs::write(
            repo.join("docs").join("environment-variables.md"),
            SMALL_DOC.replace("LARP_ONLY_HERE", "LARP_FROM_CLONE"),
        )
        .expect("clone doc");
        let clone = catalog_for(Some(&repo), &home);
        assert_eq!(clone.source, "larp's docs (your source clone)");
        assert!(clone.flag("LARP_FROM_CLONE").is_some());
        assert!(clone.flag("LARP_ONLY_HERE").is_none());
        // A clone without the document, or with one that lists nothing, is
        // skipped.
        std::fs::write(
            repo.join("docs").join("environment-variables.md"),
            "# nothing\n",
        )
        .expect("empty doc");
        assert_eq!(
            catalog_for(Some(&repo), &home).source,
            "larp's docs for v1.1.2"
        );
        std::fs::remove_file(repo.join("docs").join("environment-variables.md")).expect("rm");
        assert_eq!(
            catalog_for(Some(&repo), &home).source,
            "larp's docs for v1.1.2"
        );
        // A saved file that lists nothing falls back to the bundle of the
        // installed build (here the standard one, from BUILD.txt).
        std::fs::write(home.join(SAVED_NAME), "garbage").expect("garbage");
        assert_eq!(
            catalog_for(None, &home).source,
            "bundled list (larp v1.2.4)"
        );
        // An AMD package gets the AMD build's list; a LarpCity BUILD.txt
        // (since v1.2.4) counts as well.
        std::fs::write(
            home.join("BUILD.txt"),
            "LarpCity v1.2.4-amd - Windows AMD [Test] (FULL)
",
        )
        .expect("amd build");
        assert_eq!(
            catalog_for(None, &home).source,
            "bundled list (larp v1.2.4-amd)"
        );
        std::fs::write(
            home.join("BUILD.txt"),
            "LarpCity v1.2.4 - Windows NVIDIA (UPDATE)
",
        )
        .expect("nvidia build");
        assert_eq!(
            catalog_for(None, &home).source,
            "bundled list (larp v1.2.4)"
        );
    }

    #[test]
    fn each_build_gets_its_own_bundled_list() {
        let standard = bundled_for(None);
        assert_eq!(standard, bundled_for(Some(release::Flavor::Standard)));
        assert_eq!(standard.source, "bundled list (larp v1.2.4)");
        let amd = bundled_for(Some(release::Flavor::Amd));
        assert_eq!(amd.source, "bundled list (larp v1.2.4-amd)");
        assert!(amd.flag("LARP_ANTILAG2").is_some(), "the AMD list has it");
        assert!(
            standard.flag("LARP_ANTILAG2").is_none(),
            "the standard list has not"
        );
        assert!(standard.flag("LARP_REFLEX").is_some());
        assert!(standard.count() > 100 && amd.count() > standard.count());
        // The Intel Arc build has no list of its own bundled: the standard one.
        assert_eq!(standard, bundled_for(Some(release::Flavor::Arc)));
    }

    #[test]
    fn a_fetched_document_is_validated_and_saved_in_the_home() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("home");
        // Too short to be the real thing: refused, nothing written.
        let short = fetch_and_save(&home, "v1.1.2", &|_| Ok(SMALL_DOC.to_string()));
        assert!(short.expect_err("refused").contains("only 1 switches"));
        assert!(!home.join(SAVED_NAME).exists());
        // A fetch error is passed on.
        let failed = fetch_and_save(&home, "v1.1.2", &|_| Err("offline".to_string()));
        assert_eq!(failed, Err("offline".to_string()));
        // The real document: saved verbatim, no temporary left.
        let count = fetch_and_save(&home, "v1.2.4-amd", &|tag| {
            assert_eq!(tag, "v1.2.4-amd");
            Ok(BUNDLED_AMD.to_string())
        })
        .expect("saved");
        assert!(count >= 100);
        assert_eq!(
            std::fs::read_to_string(home.join(SAVED_NAME)).expect("file"),
            BUNDLED_AMD
        );
        assert!(!home.join(format!("{SAVED_NAME}.part")).exists());
        // In the unit tests the real fetch is off, and its failure is only a log line.
        assert!(fetch_doc("v1.1.2").is_err());
        let mut lines = Vec::new();
        refresh_saved_doc(&dir.path().join("other"), "v1.1.2", &mut |l| {
            lines.push(l.to_string())
        });
        assert!(lines[0].contains("the bundled list is used"), "{lines:?}");
        assert_eq!(
            doc_url("v1.1.2-amd"),
            "https://raw.githubusercontent.com/larpcity/larp/v1.1.2-amd/docs/environment-variables.md"
        );
        // The primary place to look, where a release is published first.
        assert_eq!(
            larpcity_doc_url("v1.3.1-arc-rc.4"),
            "https://git.larpcity.xyz/larpcity/larp/raw/tag/v1.3.1-arc-rc.4/docs/environment-variables.md"
        );
        // The GTA HUB mirror fallback.
        assert_eq!(
            gtahub_doc_url("v1.3.1-arc-rc.4"),
            "https://git.gtahub.st/github/git.larpcity.xyz--larpcity--larp/raw/tag/v1.3.1-arc-rc.4/docs/environment-variables.md"
        );
        // Fallback order is LarpCity -> GtaHub -> GitHub.
        let tried = std::cell::RefCell::new(Vec::new());
        let err = fetch_doc_with("v1.3.1-arc-rc.4", &|source, url| {
            tried.borrow_mut().push((source, url.to_string()));
            Err(format!("{} failed", source.label()))
        })
        .expect_err("all failed");
        assert_eq!(
            tried.into_inner(),
            vec![
                (
                    release::Source::LarpCity,
                    larpcity_doc_url("v1.3.1-arc-rc.4")
                ),
                (release::Source::GtaHub, gtahub_doc_url("v1.3.1-arc-rc.4")),
                (release::Source::GitHub, doc_url("v1.3.1-arc-rc.4")),
            ]
        );
        assert_eq!(
            err,
            "git.larpcity.xyz failed; git.gtahub.st failed; GitHub failed"
        );
        let tried = std::cell::RefCell::new(Vec::new());
        let ok = fetch_doc_with("v1.3.1-arc-rc.4", &|source, _| {
            tried.borrow_mut().push(source);
            if source == release::Source::GtaHub {
                Ok("docs".to_string())
            } else {
                Err("down".to_string())
            }
        })
        .expect("gtahub fallback");
        assert_eq!(ok, "docs");
        assert_eq!(
            tried.into_inner(),
            vec![release::Source::LarpCity, release::Source::GtaHub]
        );
    }

    #[test]
    fn the_page_fetches_only_for_a_package_install_without_a_saved_list() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().to_path_buf();
        assert_eq!(wants_fetch(&home), None, "no install");
        std::fs::create_dir_all(home.join("bin")).expect("bin");
        std::fs::write(home.join("bin").join("larp.exe"), b"MZ").expect("exe");
        assert_eq!(wants_fetch(&home), None, "no tag known");
        std::fs::write(home.join("BUILD.txt"), "larp v1.1.2-amd [AMD] - x\n").expect("build");
        assert_eq!(wants_fetch(&home).as_deref(), Some("v1.1.2-amd"));
        // A package with a LarpCity BUILD.txt (v1.2.4 on) and no launcher
        // marker is a known install too, so its list is fetched.
        std::fs::write(
            home.join("BUILD.txt"),
            "LarpCity v1.2.4 - Windows NVIDIA (UPDATE)
",
        )
        .expect("build");
        assert_eq!(wants_fetch(&home).as_deref(), Some("v1.2.4"));
        std::fs::write(home.join(SAVED_NAME), BUNDLED_AMD).expect("saved");
        assert_eq!(wants_fetch(&home), None, "already saved");
        assert!(safe_tag("v1.1.2-amd") && !safe_tag("../x") && !safe_tag("a b") && !safe_tag(""));
    }

    // -- the user's flags -------------------------------------------------------

    #[test]
    fn states_round_trip_and_an_empty_value_is_the_default() {
        let mut settings = Settings::default();
        assert_eq!(state_of(&settings, "LARP_X"), FlagState::Default);
        assert!(set_state(
            &mut settings,
            "LARP_X",
            FlagState::Value("1 ".into())
        ));
        assert_eq!(
            state_of(&settings, "LARP_X"),
            FlagState::Value("1 ".into()),
            "kept as typed"
        );
        assert!(
            !set_state(&mut settings, "LARP_X", FlagState::Value("1 ".into())),
            "no change"
        );
        assert!(set_state(
            &mut settings,
            "LARP_X",
            FlagState::Value("1".into())
        ));
        assert!(set_state(&mut settings, "LARP_X", FlagState::Off));
        assert_eq!(state_of(&settings, "LARP_X"), FlagState::Off);
        assert!(
            settings.larp_flags.is_empty(),
            "off and a value exclude each other"
        );
        assert!(set_state(
            &mut settings,
            "LARP_X",
            FlagState::Value("2".into())
        ));
        assert!(settings.larp_flags_off.is_empty());
        assert!(set_state(
            &mut settings,
            "LARP_X",
            FlagState::Value("  ".into())
        ));
        assert_eq!(state_of(&settings, "LARP_X"), FlagState::Default);
        assert_eq!(changed_count(&settings, None), 0);
    }

    #[test]
    fn reset_clears_values_and_offs_and_the_line_and_note_follow() {
        let mut settings = Settings::default();
        assert_eq!(flags_line(&settings, None), "flags you set: none");
        assert_eq!(launch_note(&settings, None), None);
        assert!(!reset(&mut settings));
        set_state(
            &mut settings,
            "LARP_PIPELINE_WAIT_MS",
            FlagState::Value("8".into()),
        );
        set_state(&mut settings, "LARP_HOST_MAX_WAVE", FlagState::Off);
        set_state(
            &mut settings,
            "LARP_CONTROLS",
            FlagState::Value("mnk".into()),
        );
        assert_eq!(changed_count(&settings, None), 3);
        assert_eq!(
            flags_line(&settings, None),
            "flags you set: LARP_CONTROLS=mnk, LARP_HOST_MAX_WAVE off, LARP_PIPELINE_WAIT_MS=8"
        );
        assert_eq!(
            launch_note(&settings, None).as_deref(),
            Some("3 flags set in Settings › Flags")
        );
        assert!(reset(&mut settings));
        assert!(settings.larp_flags.is_empty() && settings.larp_flags_off.is_empty());
        assert_eq!(flags_line(&settings, None), "flags you set: none");
        set_state(&mut settings, "LARP_X", FlagState::Off);
        assert_eq!(
            launch_note(&settings, None).as_deref(),
            Some("1 flag set in Settings › Flags")
        );
    }

    #[test]
    fn custom_flags_need_a_valid_name_and_a_value_and_are_listed_apart() {
        let mut settings = Settings::default();
        let catalog = bundled_for(None);
        assert!(add_custom(&mut settings, "larp_x", "1", None).is_err());
        assert!(add_custom(&mut settings, "LARP_", "1", None).is_err());
        assert!(add_custom(&mut settings, "LARP_X Y", "1", None).is_err());
        assert!(add_custom(&mut settings, "PATH", "1", None).is_err());
        assert!(add_custom(&mut settings, "LARP_X", "  ", None).is_err());
        assert!(settings.larp_flags.is_empty());
        add_custom(&mut settings, " LARP_BRAND_NEW ", " 7 ", None).expect("added");
        assert_eq!(
            settings
                .larp_flags
                .get("LARP_BRAND_NEW")
                .map(String::as_str),
            Some("7")
        );
        set_state(
            &mut settings,
            "LARP_CONTROLS",
            FlagState::Value("pad".into()),
        );
        set_state(&mut settings, "LARP_HOST_MAX_WAVE", FlagState::Off);
        assert_eq!(custom_names(&settings, &catalog, None), ["LARP_BRAND_NEW"]);
    }

    #[test]
    fn automatic_values_read_as_set_or_not_passed() {
        let auto = vec![("LARP_HOST_MAX_WAVE".to_string(), "32".to_string())];
        assert_eq!(
            automatic_text("LARP_HOST_MAX_WAVE", &auto, false),
            "Automatic: 32"
        );
        assert_eq!(
            automatic_text("LARP_LOG", &auto, false),
            "Automatic: not passed"
        );
        assert!(automatic_text("LARP_LOG", &auto, true).contains("your own environment sets it"));
        assert!(managed("LARP_HOST_MAX_WAVE").is_some() && managed("LARP_CONTROLS").is_none());
        assert_eq!(MANAGED.len(), 8);
        assert!(MANAGED.iter().all(|m| valid_name(m.name)));
    }

    // -- switches that are really another setting ---------------------------------

    /// settings.ini of the fixture, plus one option whose variable no list of
    /// ours knows.
    fn ini_with_future_option() -> LarpIni {
        let text = format!(
            "{}\n; Future thing. Something a later larp added.\n; Values: default, on. Takes effect at once. LARP_FUTURE_THING wins over it.\nfuture = default\n",
            crate::settings::larp_ini::tests::fixture("\n")
        );
        LarpIni::parse(&text)
    }

    #[test]
    fn the_fallback_list_is_the_ten_names_of_larps_settings_ini() {
        let names: Vec<&str> = INI_ENV_FALLBACK.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            [
                "LARP_RESOLUTION",
                "LARP_FRAME_RATE",
                "LARP_UPSCALER",
                "LARP_UPSCALER_SCALE",
                "LARP_SHARPENING",
                "LARP_EXPOSURE",
                "LARP_FRAME_GENERATION",
                "LARP_FRAME_GENERATOR",
                "LARP_REFLEX",
                "LARP_TEXTURE_DETAIL",
            ]
        );
        assert!(names.iter().all(|name| valid_name(name)));
        // The list does hit the documentation: every one of them is a row of
        // both bundled lists (the v1.1.2-amd list had only LARP_EXPOSURE).
        for flavor in [None, Some(release::Flavor::Amd)] {
            let catalog = bundled_for(flavor);
            let hits: Vec<&str> = names
                .iter()
                .copied()
                .filter(|name| catalog.flag(name).is_some())
                .collect();
            assert_eq!(hits, names, "{flavor:?}");
        }
    }

    #[test]
    fn without_a_settings_ini_the_fallback_names_point_to_game_settings() {
        for (name, label) in INI_ENV_FALLBACK {
            let owner = owner_of(name, None).unwrap_or_else(|| panic!("{name}"));
            assert_eq!(owner.pointer(), format!("Set in Game settings › {label}"));
        }
        assert_eq!(owner_of("LARP_CONTROLS", None), None);
        assert_eq!(owner_of("LARP_HOST_MAX_WAVE", None), None);
        assert_eq!(owner_of("LARP_FSR_PATH", None), None);
        assert_eq!(owner_of("LARP_SHADER_REPLACE", None), None);
    }

    #[test]
    fn with_a_settings_ini_its_own_names_decide_not_the_fallback_list() {
        let ini = ini_with_future_option();
        // A name only this file has.
        assert_eq!(
            owner_of("LARP_FUTURE_THING", Some(&ini)),
            Some(Owner::GameSetting {
                label: "Future thing".to_string(),
                launch_row: None,
            })
        );
        // A name the file has, with its label from the file.
        let texture = owner_of("LARP_TEXTURE_DETAIL", Some(&ini)).expect("an owner");
        assert_eq!(texture.pointer(), "Set in Game settings › Texture detail");
        assert_eq!(
            texture,
            Owner::GameSetting {
                label: "Texture detail".to_string(),
                launch_row: Some("Textures"),
            }
        );
        // A fallback name this file does not name is a flag again.
        assert_eq!(owner_of("LARP_EXPOSURE", Some(&ini)), None);
        assert_eq!(owner_of("LARP_SHARPENING", Some(&ini)), None);
        // The same name without a file is still the fallback's.
        assert!(owner_of("LARP_EXPOSURE", None).is_some());
    }

    #[test]
    fn the_launch_tabs_own_switches_are_pointers_with_or_without_a_file() {
        let ini = ini_with_future_option();
        for ini in [None, Some(&ini)] {
            let display = owner_of("LARP_DISPLAY_MODE", ini).expect("the display mode");
            assert_eq!(display, Owner::Launcher { row: "Display" });
            assert_eq!(display.pointer(), "Set on the Launch tab › Display");
            let log = owner_of("LARP_LOG", ini).expect("the log level");
            assert_eq!(log.pointer(), "Set on the Launch tab › Quiet logs");
        }
        // The managed entries say so too, and the overridable ones do not.
        assert_eq!(
            managed("LARP_DISPLAY_MODE").and_then(Managed::pointer),
            Some("Display")
        );
        assert_eq!(
            managed("LARP_LOG").and_then(Managed::pointer),
            Some("Quiet logs")
        );
        for name in [
            "LARP_HOST_MAX_WAVE",
            "LARP_FSR_PATH",
            "LARP_DLSS_PATH",
            "LARP_CACHE_DIR",
            "LARP_DATA_DIR",
            "LARP_SHADER_REPLACE",
        ] {
            assert_eq!(managed(name).and_then(Managed::pointer), None, "{name}");
        }
    }

    #[test]
    fn add_a_flag_refuses_a_name_that_is_really_another_setting() {
        let mut settings = Settings::default();
        assert_eq!(
            add_custom(&mut settings, "LARP_TEXTURE_DETAIL", "full", None),
            Err("LARP_TEXTURE_DETAIL is the Texture detail setting: change it in Game settings (or Textures on the Launch tab)".to_string())
        );
        assert_eq!(
            add_custom(&mut settings, "LARP_EXPOSURE", "1", None),
            Err("LARP_EXPOSURE is the Exposure setting: change it in Game settings".to_string())
        );
        assert_eq!(
            add_custom(&mut settings, "LARP_DISPLAY_MODE", "windowed", None),
            Err(
                "LARP_DISPLAY_MODE is set by Display on the Launch tab: change it there"
                    .to_string()
            )
        );
        assert!(add_custom(&mut settings, "LARP_LOG", "debug", None).is_err());
        let ini = ini_with_future_option();
        let refused = add_custom(&mut settings, "LARP_FUTURE_THING", "on", Some(&ini));
        assert_eq!(
            refused,
            Err(
                "LARP_FUTURE_THING is the Future thing setting: change it in Game settings"
                    .to_string()
            )
        );
        // With that file, the fallback-only names are open again.
        assert_eq!(
            add_custom(&mut settings, "LARP_SHARPENING", "1", Some(&ini)),
            Ok(())
        );
        assert_eq!(changed_count(&settings, Some(&ini)), 1);
        assert_eq!(
            set_names(&settings),
            ["LARP_SHARPENING"],
            "nothing else was stored"
        );
    }

    #[test]
    fn stored_values_for_such_names_do_not_count_and_are_listed_for_removal() {
        let catalog = bundled_for(None);
        let mut settings = Settings::default();
        // From an older build or by hand.
        settings
            .larp_flags
            .insert("LARP_TEXTURE_DETAIL".into(), "full".into());
        settings
            .larp_flags
            .insert("LARP_EXPOSURE".into(), "1.0".into());
        settings.larp_flags_off.insert("LARP_DISPLAY_MODE".into());
        settings
            .larp_flags
            .insert("LARP_CONTROLS".into(), "mnk".into());
        settings
            .larp_flags
            .insert("LARP_BRAND_NEW".into(), "7".into());
        assert_eq!(
            applied_names(&settings, None),
            ["LARP_BRAND_NEW", "LARP_CONTROLS"]
        );
        assert_eq!(changed_count(&settings, None), 2);
        assert_eq!(
            flags_line(&settings, None),
            "flags you set: LARP_BRAND_NEW=7, LARP_CONTROLS=mnk"
        );
        assert_eq!(
            launch_note(&settings, None).as_deref(),
            Some("2 flags set in Settings › Flags")
        );
        // The group lists the unknown one and the stale ones (even LARP_EXPOSURE,
        // which the documentation has), not the documented applied one.
        assert_eq!(
            custom_names(&settings, &catalog, None),
            [
                "LARP_BRAND_NEW",
                "LARP_DISPLAY_MODE",
                "LARP_EXPOSURE",
                "LARP_TEXTURE_DETAIL"
            ]
        );
        // Removing one is setting it to the default.
        assert!(set_state(
            &mut settings,
            "LARP_TEXTURE_DETAIL",
            FlagState::Default
        ));
        assert!(set_state(
            &mut settings,
            "LARP_DISPLAY_MODE",
            FlagState::Default
        ));
        assert!(!settings.larp_flags_off.contains("LARP_DISPLAY_MODE"));
        // Reset clears the stale ones too.
        assert!(reset(&mut settings));
        assert!(set_names(&settings).is_empty());
    }
}
