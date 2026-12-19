//! The VODKA page's "8 GB card" setting: one switch for a card with 8 GB of
//! video memory (or less). It sets what VODKA is tested with on an 8 GB
//! RTX 3070: the Series S profile (1080p output, `--console series-s`) and,
//! in VODKA's settings.ini, frame generation and Neural Rendering off.
//!
//! The launch does not force anything: turning it on writes those values once
//! (the profile is the launcher's own, shared by every emulator; the other two
//! are VODKA's settings, so its F10 menu stays free to change them). It shows
//! as on whenever they are what is set, whoever set them. Turning it off puts
//! back what turning it on changed, unless something changed it since.

use eframe::egui;
use serde::{Deserialize, Serialize};

use crate::gpu::{self, AdapterInfo};
use crate::settings::larp_ini::{DEFAULT_VALUE, IniError, IniSession, LarpIni};
use crate::settings::{LarpProfile, Settings};
use crate::style::{self, Tone};

/// A card with this much video memory or less gets the note suggesting the
/// setting (an 8 GB card reports 8 GiB or a little less).
pub const SMALL_CARD_BYTES: u64 = 8 << 30;

/// settings.ini's frame generation option.
pub const FRAME_GENERATION: &str = "frame_generation";
/// settings.ini's Neural Rendering (DLSS 5) option.
pub const NEURAL_RENDERING: &str = "neural_rendering";
/// settings.ini's upscaler option: frame generation needs one of VODKA's.
const UPSCALER: &str = "upscaler";
const OFF: &str = "off";
const ON: &str = "on";

/// The switch's text.
pub const LABEL: &str = "8 GB card";

/// What the row says under the switch.
pub const HINT: &str = "For cards with 8 GB of video memory: the Series S profile (1080p output) with frame generation and Neural Rendering off, the setup VODKA is tested with on an 8 GB RTX 3070. The profile is shared with the other emulators. If the VRAM row of VODKA's F9 panel still fills, choose Optimized textures.";

/// What the row says while VODKA runs.
pub const RUNNING_NOTE: &str = "Close VODKA to change it.";

/// What turning the setting on changed, so turning it off can put it back.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Before {
    /// The profile before.
    pub profile: LarpProfile,
    /// settings.ini's `frame_generation` before; `None`: it was not changed.
    pub frame_generation: Option<String>,
    /// settings.ini's `neural_rendering` before; `None`: it was not changed.
    pub neural_rendering: Option<String>,
}

fn is(value: &str, wanted: &str) -> bool {
    value.trim().eq_ignore_ascii_case(wanted)
}

/// Whether frame generation is off: `off`, or `default` while the upscaler is
/// the title's own (frame generation needs DLSS, FSR or XeSS, and VODKA's
/// default upscaler is the title's). No file yet is VODKA's defaults, so
/// off; so is a VODKA without the option.
fn frame_generation_off(ini: Option<&LarpIni>) -> bool {
    let Some(ini) = ini else {
        return true;
    };
    match ini.get(FRAME_GENERATION) {
        None => true,
        Some(value) if is(value, OFF) => true,
        Some(value) if is(value, DEFAULT_VALUE) => ini
            .get(UPSCALER)
            .is_none_or(|upscaler| is(upscaler, DEFAULT_VALUE) || is(upscaler, OFF)),
        Some(_) => false,
    }
}

/// Whether Neural Rendering is off: anything but `on` (it is off by default).
fn neural_rendering_off(ini: Option<&LarpIni>) -> bool {
    ini.and_then(|ini| ini.get(NEURAL_RENDERING))
        .is_none_or(|value| !is(value, ON))
}

/// Whether the setting is on: the Series S profile, and frame generation and
/// Neural Rendering off in `ini` (VODKA's settings.ini, `None` before VODKA
/// has made it).
pub fn is_on(profile: LarpProfile, ini: Option<&LarpIni>) -> bool {
    profile == LarpProfile::SeriesS && frame_generation_off(ini) && neural_rendering_off(ini)
}

/// The settings.ini writes turning the setting on makes: `off` for each of
/// the two options that is not off. None without a file.
pub fn on_writes(ini: Option<&LarpIni>) -> Vec<(&'static str, String)> {
    let mut writes = Vec::new();
    if !frame_generation_off(ini) {
        writes.push((FRAME_GENERATION, OFF.to_string()));
    }
    if !neural_rendering_off(ini) {
        writes.push((NEURAL_RENDERING, OFF.to_string()));
    }
    writes
}

/// The settings.ini writes turning the setting off makes: each value turning
/// it on changed goes back, while it is still `off` (one changed since, in
/// F10 or in the Graphics card, is left as it is).
pub fn off_writes(ini: Option<&LarpIni>, before: Option<&Before>) -> Vec<(&'static str, String)> {
    let (Some(ini), Some(before)) = (ini, before) else {
        return Vec::new();
    };
    let mut writes = Vec::new();
    for (key, old) in [
        (FRAME_GENERATION, &before.frame_generation),
        (NEURAL_RENDERING, &before.neural_rendering),
    ] {
        if let Some(old) = old
            && ini.get(key).is_some_and(|now| is(now, OFF))
        {
            writes.push((key, old.clone()));
        }
    }
    writes
}

/// Writes `writes` to the file of `session` (nothing to write is no write).
fn write(session: &mut IniSession, writes: &[(&'static str, String)]) -> Result<(), IniError> {
    if writes.is_empty() {
        return Ok(());
    }
    let pairs: Vec<(&str, String)> = writes.iter().map(|(k, v)| (*k, v.clone())).collect();
    session.set_many(&pairs)
}

/// Turns the setting on: writes [`on_writes`] to VODKA's settings.ini, sets
/// the Series S profile and remembers what was there before
/// ([`Settings::vodka_8gb_before`]). A refused write changes nothing.
pub fn turn_on(settings: &mut Settings, session: &mut IniSession) -> Result<(), IniError> {
    let writes = on_writes(session.ini());
    let old = |key: &str| {
        writes
            .iter()
            .any(|(changed, _)| *changed == key)
            .then(|| {
                session
                    .ini()
                    .and_then(|ini| ini.get(key))
                    .map(str::to_string)
            })
            .flatten()
    };
    let before = Before {
        profile: settings.larp.profile,
        frame_generation: old(FRAME_GENERATION),
        neural_rendering: old(NEURAL_RENDERING),
    };
    write(session, &writes)?;
    settings.larp.profile = LarpProfile::SeriesS;
    settings.vodka_8gb_before = Some(before);
    Ok(())
}

/// Turns the setting off: puts back what [`turn_on`] changed
/// ([`off_writes`], and the profile before), and when that alone leaves it on
/// (nothing remembered, or nothing to put back) sets the Series X profile. A
/// refused write changes nothing.
pub fn turn_off(settings: &mut Settings, session: &mut IniSession) -> Result<(), IniError> {
    let before = settings.vodka_8gb_before.clone();
    write(session, &off_writes(session.ini(), before.as_ref()))?;
    let mut profile = before.map_or(LarpProfile::SeriesX, |before| before.profile);
    if is_on(profile, session.ini()) {
        profile = LarpProfile::SeriesX;
    }
    settings.larp.profile = profile;
    settings.vodka_8gb_before = None;
    Ok(())
}

/// The note under the switch while it is off and the card the launch uses
/// has [`SMALL_CARD_BYTES`] or less (and some: an unknown size says nothing).
pub fn small_card_note(card: Option<&AdapterInfo>) -> Option<String> {
    let card = card?;
    let bytes = card.dedicated_vram_bytes;
    (bytes > 0 && bytes <= SMALL_CARD_BYTES).then(|| {
        format!(
            "{} has {} of video memory: turn this on.",
            card.name,
            gpu::vram_gb_string(bytes)
        )
    })
}

/// Draws the row: the switch, what it does, and while it is off on a card of
/// 8 GB or less the note saying so. `card` is the card the launch uses
/// (`None` while the scan runs); `busy` is whether VODKA runs (its
/// settings.ini is not written then, and the switch waits). A refused write
/// goes to the session's error, which the Memory card shows below its rows.
/// Returns whether settings.toml must be saved.
pub fn row(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    session: &mut IniSession,
    card: Option<&AdapterInfo>,
    busy: bool,
) -> bool {
    let on = is_on(settings.larp.profile, session.ini());
    let mut checked = on;
    let mut save = false;
    style::row(ui, "", |ui| {
        ui.vertical(|ui| {
            let clicked = ui
                .add_enabled(!busy, egui::Checkbox::new(&mut checked, LABEL))
                .changed();
            if clicked && checked != on {
                let result = if checked {
                    turn_on(settings, session)
                } else {
                    turn_off(settings, session)
                };
                match result {
                    Ok(()) => save = true,
                    Err(error) => session.error = Some(error.to_string()),
                }
            }
            style::note(ui, HINT, Tone::Muted);
            if busy {
                style::note(ui, RUNNING_NOTE, Tone::Muted);
            } else if !is_on(settings.larp.profile, session.ini())
                && let Some(note) = small_card_note(card)
            {
                style::note(ui, note, Tone::Accent);
            }
        });
    });
    save
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    /// A settings.ini with VODKA's three options at these values.
    fn ini_text(upscaler: &str, frame_generation: &str, neural_rendering: &str) -> String {
        format!(
            "[picture]\n\
             ; Upscaler. What upscales.\n\
             ; Values: default, off, dlss, fsr, xess. Takes effect at once. LARP_UPSCALER wins over it.\n\
             upscaler = {upscaler}\n\
             \n\
             ; Neural Rendering (DLSS 5). Off by default.\n\
             ; Values: default, off, on. Takes effect at once.\n\
             neural_rendering = {neural_rendering}\n\
             \n\
             ; Frame generation. Pictures generated between the title's frames.\n\
             ; Values: default, off, 2x, 3x, 4x. Takes effect at once. LARP_FRAME_GENERATION wins over it.\n\
             frame_generation = {frame_generation}\n"
        )
    }

    fn parsed(upscaler: &str, frame_generation: &str, neural_rendering: &str) -> LarpIni {
        LarpIni::parse(&ini_text(upscaler, frame_generation, neural_rendering))
    }

    /// A VODKA data folder holding a settings.ini of this text, a game exe,
    /// and a session that has read the file.
    fn session_with(text: &str) -> (tempfile::TempDir, PathBuf, PathBuf, IniSession) {
        let dir = tempfile::tempdir().expect("a temp dir");
        let game = dir.path().join("game").join("game_scarlett_master.exe");
        std::fs::create_dir_all(game.parent().expect("a folder")).expect("the game folder");
        std::fs::write(&game, b"MZ").expect("a game");
        let data = dir.path().join("vodka").join("data");
        let file = data.join("7952987A").join("settings.ini");
        std::fs::create_dir_all(file.parent().expect("a folder")).expect("the data folder");
        std::fs::write(&file, text).expect("the file");
        let mut session = IniSession::new();
        session.tick_port(Instant::now(), Some(&game), &data, false);
        assert!(session.ini().is_some(), "the session read the file");
        (dir, game, file, session)
    }

    fn file_value(file: &Path, key: &str) -> Option<String> {
        let text = std::fs::read_to_string(file).expect("read");
        LarpIni::parse(&text).get(key).map(str::to_string)
    }

    fn card(vram: u64) -> AdapterInfo {
        AdapterInfo {
            name: "NVIDIA GeForce RTX 3070".into(),
            vendor_id: 0x10DE,
            device_id: 1,
            dedicated_vram_bytes: vram,
            luid: 1,
            is_hardware: true,
            sm66: true,
            mesh_shaders: true,
            note: String::new(),
        }
    }

    /// On is the Series S profile with frame generation and Neural Rendering
    /// off; a `default` frame generation counts as off only while no upscaler
    /// of VODKA's is chosen, and no file is VODKA's defaults.
    #[test]
    fn it_is_on_with_series_s_and_frame_generation_and_neural_rendering_off() {
        let s = LarpProfile::SeriesS;
        let x = LarpProfile::SeriesX;
        assert!(is_on(s, None));
        assert!(!is_on(x, None));
        assert!(is_on(s, Some(&parsed("dlss", "off", "default"))));
        assert!(is_on(s, Some(&parsed("default", "default", "off"))));
        assert!(is_on(s, Some(&parsed("off", "default", "default"))));
        assert!(!is_on(x, Some(&parsed("dlss", "off", "off"))));
        assert!(!is_on(s, Some(&parsed("dlss", "2x", "off"))));
        assert!(
            !is_on(s, Some(&parsed("fsr", "default", "off"))),
            "FSR may generate"
        );
        assert!(!is_on(s, Some(&parsed("dlss", "off", "on"))));
        // A VODKA without the two options.
        assert!(is_on(s, Some(&LarpIni::parse("[picture]\n"))));
    }

    #[test]
    fn turning_it_on_writes_only_what_is_not_off() {
        assert!(on_writes(None).is_empty());
        assert!(on_writes(Some(&parsed("dlss", "off", "default"))).is_empty());
        assert_eq!(
            on_writes(Some(&parsed("dlss", "2x", "on"))),
            [
                (FRAME_GENERATION, "off".to_string()),
                (NEURAL_RENDERING, "off".to_string())
            ]
        );
        assert_eq!(
            on_writes(Some(&parsed("xess", "default", "off"))),
            [(FRAME_GENERATION, "off".to_string())]
        );
    }

    /// On writes the file and the profile and remembers both; off puts them
    /// back exactly.
    #[test]
    fn on_then_off_puts_everything_back() {
        let (_dir, _game, file, mut session) = session_with(&ini_text("dlss", "3x", "on"));
        let mut settings = Settings::default();
        turn_on(&mut settings, &mut session).expect("on");
        assert_eq!(settings.larp.profile, LarpProfile::SeriesS);
        assert_eq!(file_value(&file, FRAME_GENERATION).as_deref(), Some("off"));
        assert_eq!(file_value(&file, NEURAL_RENDERING).as_deref(), Some("off"));
        assert_eq!(file_value(&file, UPSCALER).as_deref(), Some("dlss"));
        assert_eq!(
            settings.vodka_8gb_before,
            Some(Before {
                profile: LarpProfile::SeriesX,
                frame_generation: Some("3x".to_string()),
                neural_rendering: Some("on".to_string()),
            })
        );
        assert!(is_on(settings.larp.profile, session.ini()));

        turn_off(&mut settings, &mut session).expect("off");
        assert_eq!(settings.larp.profile, LarpProfile::SeriesX);
        assert_eq!(file_value(&file, FRAME_GENERATION).as_deref(), Some("3x"));
        assert_eq!(file_value(&file, NEURAL_RENDERING).as_deref(), Some("on"));
        assert_eq!(settings.vodka_8gb_before, None);
        assert!(!is_on(settings.larp.profile, session.ini()));
    }

    /// Series S before stays Series S when putting frame generation back is
    /// enough to turn it off; a value changed since is left alone.
    #[test]
    fn off_keeps_a_series_s_from_before_and_what_changed_since() {
        let (_dir, _game, file, mut session) = session_with(&ini_text("dlss", "2x", "on"));
        let mut settings = Settings::default();
        settings.larp.profile = LarpProfile::SeriesS;
        turn_on(&mut settings, &mut session).expect("on");
        // Neural Rendering is turned on again by hand (F10) since.
        session.set(NEURAL_RENDERING, "on").expect("a write");
        turn_off(&mut settings, &mut session).expect("off");
        assert_eq!(settings.larp.profile, LarpProfile::SeriesS);
        assert_eq!(file_value(&file, FRAME_GENERATION).as_deref(), Some("2x"));
        assert_eq!(file_value(&file, NEURAL_RENDERING).as_deref(), Some("on"));
        assert!(!is_on(settings.larp.profile, session.ini()));
    }

    /// With nothing remembered (the user's own choices made it on), off is
    /// the Series X profile and the file is not touched.
    #[test]
    fn off_with_nothing_remembered_is_series_x() {
        let text = ini_text("dlss", "off", "off");
        let (_dir, _game, file, mut session) = session_with(&text);
        let mut settings = Settings::default();
        settings.larp.profile = LarpProfile::SeriesS;
        assert!(is_on(settings.larp.profile, session.ini()));
        turn_off(&mut settings, &mut session).expect("off");
        assert_eq!(settings.larp.profile, LarpProfile::SeriesX);
        assert_eq!(std::fs::read_to_string(&file).expect("read"), text);
    }

    /// Before VODKA has made its settings.ini, on is the profile alone (and
    /// off puts the profile back).
    #[test]
    fn without_a_file_it_is_the_profile() {
        let mut session = IniSession::new();
        let mut settings = Settings::default();
        turn_on(&mut settings, &mut session).expect("on");
        assert_eq!(settings.larp.profile, LarpProfile::SeriesS);
        assert!(is_on(settings.larp.profile, session.ini()));
        turn_off(&mut settings, &mut session).expect("off");
        assert_eq!(settings.larp.profile, LarpProfile::SeriesX);
    }

    /// While VODKA runs the write is refused: nothing changes.
    #[test]
    fn a_refused_write_changes_nothing() {
        let text = ini_text("dlss", "2x", "default");
        let (_dir, game, file, mut session) = session_with(&text);
        let data = file
            .parent()
            .and_then(Path::parent)
            .expect("the data folder");
        // Past the poll interval, so this tick looks again.
        let later = Instant::now() + std::time::Duration::from_secs(5);
        session.tick_port(later, Some(&game), data, true);
        assert!(session.busy());
        let mut settings = Settings::default();
        assert!(turn_on(&mut settings, &mut session).is_err());
        assert_eq!(settings, Settings::default());
        assert_eq!(std::fs::read_to_string(&file).expect("read"), text);
    }

    #[test]
    fn the_note_is_for_cards_of_8_gb_or_less() {
        assert_eq!(
            small_card_note(Some(&card(8 << 30))).as_deref(),
            Some("NVIDIA GeForce RTX 3070 has 8 GB of video memory: turn this on.")
        );
        assert!(small_card_note(Some(&card(8176 << 20))).is_some());
        assert!(small_card_note(Some(&card(6 << 30))).is_some());
        assert_eq!(small_card_note(Some(&card(12 << 30))), None);
        assert_eq!(small_card_note(Some(&card(0))), None);
        assert_eq!(small_card_note(None), None);
    }
}
