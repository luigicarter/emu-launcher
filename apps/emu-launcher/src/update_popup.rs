//! The "update available" pop-up: one small modal over the window when the
//! launcher itself, or the larp that is installed, has a newer release. At
//! most one at a time, the launcher's first; never while a launch is running
//! (the one-time save-merge note on the Launch tab does not hold it back).
//! "Later" closes it until the next
//! start, "Skip this version" is remembered in settings.toml (the top-bar
//! update button and the Setup tab still offer that version).

use std::time::{Duration, Instant};

use eframe::egui;

use crate::larp_install::{self, InstallState};
use crate::larp_release::{self as release, Action, ReleaseInfo, Stage};
use crate::self_update::{self, LauncherRelease, SelfUpdater};
use crate::settings::Settings;
use crate::settings::larp_ini::{larp_busy, running_larp_images};
use crate::style::Tone;

/// Which update the pop-up is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Launcher,
    Larp,
}

/// What the pop-up remembers for this run of the launcher (nothing is saved
/// except through the skip buttons).
#[derive(Debug, Default)]
pub struct PopupState {
    /// "Later" was pressed for the launcher / larp: no more until next start.
    launcher_later: bool,
    larp_later: bool,
    /// larp from the install runs (looked at once a second).
    larp_running: bool,
    running_checked: Option<Instant>,
}

// ---------------------------------------------------------------------------
// Pure helpers.

/// Whether `tag` is the version the user skipped.
pub fn is_skipped(skipped: Option<&str>, tag: &str) -> bool {
    skipped.is_some_and(|skipped| skipped == tag)
}

/// Which pop-up shows now: `None` while `blocked` (a launch is running). An
/// update that is running keeps its pop-up
/// (`forced`). Otherwise the launcher's comes first, then larp's; one that was
/// skipped or put off with "Later" does not.
pub fn pick(
    state: &PopupState,
    settings: &Settings,
    launcher_tag: Option<&str>,
    larp_tag: Option<&str>,
    forced: Option<Kind>,
    blocked: bool,
) -> Option<Kind> {
    if let Some(kind) = forced {
        return Some(kind);
    }
    if blocked {
        return None;
    }
    if let Some(tag) = launcher_tag
        && !state.launcher_later
        && !is_skipped(settings.launcher_skipped_tag.as_deref(), tag)
    {
        return Some(Kind::Launcher);
    }
    if let Some(tag) = larp_tag
        && !state.larp_later
        && !is_skipped(settings.larp_skipped_tag.as_deref(), tag)
    {
        return Some(Kind::Larp);
    }
    None
}

/// "emu launcher v0.2.0 is available (you have v0.1.0)".
pub fn launcher_body(latest_tag: &str, current_version: &str) -> String {
    format!("emu launcher {latest_tag} is available (you have v{current_version})")
}

/// "larp v1.1.5-amd is available (you have v1.1.2-amd)".
pub fn larp_body(latest_tag: &str, installed_tag: &str) -> String {
    format!("larp {latest_tag} is available (you have {installed_tag})")
}

/// The larp tag the pop-up offers: the newest of the chosen build when it is
/// an update or a switch of what is installed (not a first install).
pub fn larp_offer<'a>(install: &'a InstallState, settings: &Settings) -> Option<&'a ReleaseInfo> {
    match install.action(settings)? {
        Action::Update | Action::Switch => install.latest.as_ref(),
        Action::Install | Action::UpToDate => None,
    }
}

impl PopupState {
    /// Puts the pop-up off until the next start.
    pub fn later(&mut self, kind: Kind) {
        match kind {
            Kind::Launcher => self.launcher_later = true,
            Kind::Larp => self.larp_later = true,
        }
    }

    /// Remembers "Skip this version" in the settings.
    pub fn skip(&mut self, kind: Kind, settings: &mut Settings, tag: &str) {
        match kind {
            Kind::Launcher => settings.launcher_skipped_tag = Some(tag.to_string()),
            Kind::Larp => settings.larp_skipped_tag = Some(tag.to_string()),
        }
        self.later(kind);
    }

    /// Looks (once a second) whether larp from the install runs.
    fn refresh_running(&mut self, install: &InstallState, now: Instant) {
        if self
            .running_checked
            .is_some_and(|at| now.duration_since(at) < Duration::from_secs(1))
        {
            return;
        }
        self.running_checked = Some(now);
        self.larp_running = larp_busy(
            false,
            install.installed_exe.as_deref(),
            &running_larp_images(),
        );
    }
}

// ---------------------------------------------------------------------------
// Drawing.

fn open_url(url: &str) {
    if url.starts_with("https://") {
        let _ = std::process::Command::new("explorer").arg(url).spawn();
    }
}

fn small(ui: &mut egui::Ui, text: impl Into<String>, tone: Tone) {
    crate::style::note(ui, text, tone);
}

/// A progress bar for a running download or unpack.
fn progress_bar(ui: &mut egui::Ui, stage: Stage, done: u64, total: u64) {
    let fraction = larp_install::stage_fraction(stage, done, total);
    let mut bar = egui::ProgressBar::new(fraction.unwrap_or(0.0))
        .text(larp_install::stage_text(stage, done, total))
        .fill(crate::style::ACCENT)
        .corner_radius(egui::CornerRadius::same(crate::style::WIDGET_RADIUS))
        .desired_height(22.0);
    if fraction.is_none() {
        bar = bar.animate(true);
    }
    ui.add(bar);
}

/// Draws the pop-up that is due, if any. `blocked`: a launch is running.
/// Returns whether settings.toml has
/// to be saved (a skipped version).
pub fn show(
    ctx: &egui::Context,
    state: &mut PopupState,
    settings: &mut Settings,
    updater: &mut SelfUpdater,
    install: &mut InstallState,
    blocked: bool,
) -> bool {
    state.refresh_running(install, Instant::now());
    let launcher: Option<LauncherRelease> = updater.available.clone();
    let larp: Option<ReleaseInfo> = larp_offer(install, settings).cloned();
    let forced = if updater.updating() {
        Some(Kind::Launcher)
    } else if install.running() && install.switching().is_none() {
        Some(Kind::Larp)
    } else {
        None
    };
    let Some(kind) = pick(
        state,
        settings,
        launcher.as_ref().map(|release| release.tag.as_str()),
        larp.as_ref().map(|release| release.tag.as_str()),
        forced,
        blocked,
    ) else {
        return false;
    };
    let mut save = false;
    crate::style::modal(ctx, egui::Id::unique("update-popup"), |ui| match kind {
        Kind::Launcher => {
            let Some(latest) = &launcher else { return };
            crate::style::modal_title(ui, "emu launcher update available");
            ui.label(launcher_body(&latest.tag, self_update::CURRENT_VERSION));
            if !latest.html_url.is_empty() && ui.link("What's new").clicked() {
                open_url(&latest.html_url);
            }
            ui.add_space(6.0);
            if let Some((stage, done, total)) = updater.progress() {
                progress_bar(ui, stage, done, total);
            } else {
                crate::style::modal_buttons(ui, |ui| {
                    if crate::style::primary_button(ui, "Update & restart").clicked() {
                        updater.start_update();
                    }
                    if crate::style::secondary_button(ui, "Later").clicked() {
                        state.later(Kind::Launcher);
                    }
                    if crate::style::secondary_button(ui, "Skip this version").clicked() {
                        state.skip(Kind::Launcher, settings, &latest.tag);
                        save = true;
                    }
                });
            }
            if let Some(note) = &updater.note {
                small(ui, note.text.clone(), note.tone);
            }
        }
        Kind::Larp => {
            let Some(latest) = &larp else { return };
            let installed = install
                .installed
                .as_ref()
                .map(|installed| installed.tag.clone())
                .unwrap_or_default();
            crate::style::modal_title(ui, "larp update available");
            ui.label(larp_body(&latest.tag, &installed));
            if !latest.html_url.is_empty() && ui.link("What's new").clicked() {
                open_url(&latest.html_url);
            }
            if let Some(line) = release::shader_line(&latest.history, &installed) {
                ui.add_space(4.0);
                crate::style::info_line(ui, line);
            }
            ui.add_space(6.0);
            if let Some((stage, done, total)) = install.progress() {
                progress_bar(ui, stage, done, total);
                if matches!(
                    stage,
                    Stage::Checking | Stage::Downloading | Stage::Unpacking
                ) && crate::style::secondary_button(ui, "Cancel").clicked()
                {
                    install.cancel();
                }
            } else {
                crate::style::modal_buttons(ui, |ui| {
                    if ui
                        .add_enabled_ui(!state.larp_running, |ui| {
                            crate::style::primary_button(ui, "Update now")
                        })
                        .inner
                        .clicked()
                    {
                        install.start_run(settings);
                    }
                    if crate::style::secondary_button(ui, "Later").clicked() {
                        state.later(Kind::Larp);
                    }
                    if crate::style::secondary_button(ui, "Skip this version").clicked() {
                        state.skip(Kind::Larp, settings, &latest.tag);
                        save = true;
                    }
                });
                if state.larp_running {
                    small(ui, "Close the game first", Tone::Warn);
                }
            }
            if let Some(Err(error)) = &install.result {
                small(ui, format!("Failed: {error}"), Tone::Bad);
            }
        }
    });
    save
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::larp_release::{Flavor, Installed, ReleaseNote, ShaderCache};

    fn settings() -> Settings {
        Settings::default()
    }

    fn launcher(tag: &str) -> LauncherRelease {
        LauncherRelease {
            tag: tag.into(),
            html_url: "https://example.invalid/r".into(),
            size: 3_000_000,
            url: String::new(),
            sha256: "0".repeat(64),
        }
    }

    fn larp_release(tag: &str, history: Vec<ReleaseNote>) -> ReleaseInfo {
        ReleaseInfo {
            tag: tag.into(),
            name: tag.into(),
            flavor: Flavor::Amd,
            prerelease: true,
            published_at: "2026-12-05T10:00:00Z".into(),
            html_url: "https://example.invalid/larp".into(),
            asset_name: "a.zip".into(),
            size: 1,
            url: String::new(),
            source: release::Source::GitHub,
            sha256: "0".repeat(64),
            history,
        }
    }

    fn note(tag: &str, shader: Option<ShaderCache>) -> ReleaseNote {
        ReleaseNote {
            tag: tag.into(),
            shader,
        }
    }

    fn installed(tag: &str) -> Installed {
        Installed {
            tag: tag.into(),
            build: Flavor::Amd,
            asset: String::new(),
            sha256: String::new(),
            installed_at: 0,
        }
    }

    #[test]
    fn a_skipped_tag_is_only_that_tag() {
        assert!(is_skipped(Some("v1.1.5-amd"), "v1.1.5-amd"));
        assert!(!is_skipped(Some("v1.1.5-amd"), "v1.1.6-amd"));
        assert!(!is_skipped(None, "v1.1.5-amd"));
        // Skipping remembers it in the settings, and "Later" for this run.
        let mut settings = settings();
        let mut state = PopupState::default();
        state.skip(Kind::Larp, &mut settings, "v1.1.5-amd");
        assert_eq!(settings.larp_skipped_tag.as_deref(), Some("v1.1.5-amd"));
        assert_eq!(settings.launcher_skipped_tag, None);
        state.skip(Kind::Launcher, &mut settings, "v0.2.0");
        assert_eq!(settings.launcher_skipped_tag.as_deref(), Some("v0.2.0"));
        assert!(state.larp_later && state.launcher_later);
        // A newer tag than the skipped one asks again (in a later run).
        let fresh = PopupState::default();
        assert_eq!(
            pick(
                &fresh,
                &settings,
                Some("v0.2.0"),
                Some("v1.1.5-amd"),
                None,
                false
            ),
            None,
            "both skipped"
        );
        assert_eq!(
            pick(
                &fresh,
                &settings,
                Some("v0.3.0"),
                Some("v1.1.6-amd"),
                None,
                false
            ),
            Some(Kind::Launcher)
        );
    }

    #[test]
    fn the_launchers_popup_comes_before_larps_and_only_one_shows() {
        let settings = settings();
        let mut state = PopupState::default();
        let both = |state: &PopupState| {
            pick(
                state,
                &settings,
                Some("v0.2.0"),
                Some("v1.1.5-amd"),
                None,
                false,
            )
        };
        assert_eq!(both(&state), Some(Kind::Launcher));
        // Later on the launcher's: now larp's.
        state.later(Kind::Launcher);
        assert_eq!(both(&state), Some(Kind::Larp));
        // Later on that too: none for the rest of the run.
        state.later(Kind::Larp);
        assert_eq!(both(&state), None);
        // Only larp's is on offer: larp's; only the launcher's: the launcher's.
        let fresh = PopupState::default();
        assert_eq!(
            pick(&fresh, &settings, None, Some("v1.1.5-amd"), None, false),
            Some(Kind::Larp)
        );
        assert_eq!(
            pick(&fresh, &settings, Some("v0.2.0"), None, None, false),
            Some(Kind::Launcher)
        );
        assert_eq!(pick(&fresh, &settings, None, None, None, false), None);
    }

    #[test]
    fn no_popup_while_a_launch_runs_or_the_first_start_note_is_up_but_a_running_update_stays() {
        let settings = settings();
        let state = PopupState::default();
        assert_eq!(
            pick(
                &state,
                &settings,
                Some("v0.2.0"),
                Some("v1.1.5-amd"),
                None,
                true
            ),
            None
        );
        // An update the user started keeps its own pop-up, even when "Later"
        // was pressed before or a launch is (somehow) running.
        let mut later = PopupState::default();
        later.later(Kind::Larp);
        assert_eq!(
            pick(
                &later,
                &settings,
                Some("v0.2.0"),
                Some("v1.1.5-amd"),
                Some(Kind::Larp),
                true
            ),
            Some(Kind::Larp)
        );
        assert_eq!(
            pick(&later, &settings, None, None, Some(Kind::Launcher), false),
            Some(Kind::Launcher)
        );
    }

    #[test]
    fn the_bodies_say_what_is_available_and_what_you_have() {
        assert_eq!(
            launcher_body("v0.2.0", "0.1.0"),
            "emu launcher v0.2.0 is available (you have v0.1.0)"
        );
        assert_eq!(
            larp_body("v1.1.5-amd", "v1.1.2-amd"),
            "larp v1.1.5-amd is available (you have v1.1.2-amd)"
        );
    }

    #[test]
    fn the_shader_line_follows_every_release_newer_than_the_installed_one() {
        let line =
            |history: &[ReleaseNote], installed: &str| release::shader_line(history, installed);
        let full = "First launch after updating recompiles all shaders (a few minutes)";
        let partial = "A few shaders rebuild on the first launch";
        let none = "No shader recompile";
        use ShaderCache::{Full, None as No, Partial};
        // Newest first, as GitHub lists them. FULL anywhere above the installed
        // release wins, even when the newest says NONE.
        let history = [
            note("v1.1.5-amd", Some(No)),
            note("v1.1.4-amd", Some(Full)),
            note("v1.1.3-amd", Some(Partial)),
            note("v1.1.2-amd", Some(Full)),
        ];
        assert_eq!(line(&history, "v1.1.2-amd"), Some(full));
        // The installed release's own notes do not count.
        assert_eq!(
            line(&history, "v1.1.4-amd"),
            Some(none),
            "only v1.1.5 is newer: NONE"
        );
        assert_eq!(line(&history, "v1.1.3-amd"), Some(full));
        // PARTIAL beats NONE.
        let partial_history = [
            note("v1.1.5-amd", Some(No)),
            note("v1.1.4-amd", Some(Partial)),
            note("v1.1.3-amd", Some(No)),
        ];
        assert_eq!(line(&partial_history, "v1.1.2-amd"), Some(partial));
        // Every one NONE: no recompile.
        let all_none = [note("v1.1.5-amd", Some(No)), note("v1.1.4-amd", Some(No))];
        assert_eq!(line(&all_none, "v1.1.3-amd"), Some(none));
        // A release that does not say (and no FULL or PARTIAL): no line.
        let unknown = [note("v1.1.5-amd", Some(No)), note("v1.1.4-amd", None)];
        assert_eq!(line(&unknown, "v1.1.3-amd"), None);
        // ...but a FULL or PARTIAL elsewhere still decides.
        let mixed = [note("v1.1.5-amd", None), note("v1.1.4-amd", Some(Partial))];
        assert_eq!(line(&mixed, "v1.1.3-amd"), Some(partial));
        // Nothing newer, or no history: no line.
        assert_eq!(line(&history, "v1.1.5-amd"), None);
        assert_eq!(line(&[], "v1.1.2-amd"), None);
        // Numbers, not text: v1.1.10 is newer than v1.1.9.
        assert_eq!(
            line(&[note("v1.1.10-amd", Some(Full))], "v1.1.9-amd"),
            Some(full)
        );
    }

    #[test]
    fn the_notes_line_is_found_in_any_case_with_or_without_marks() {
        use ShaderCache::{Full, None as No, Partial};
        let p = release::parse_shader_cache;
        assert_eq!(p("Shader/pipeline cache (first launch): FULL"), Some(Full));
        assert_eq!(
            p("**Shader/pipeline cache (what rebuilds):** PARTIAL"),
            Some(Partial)
        );
        assert_eq!(p("- shader/pipeline cache (x) :  none  "), Some(No));
        assert_eq!(
            p("## Notes\n\n**SHADER/PIPELINE CACHE (cold)**: **Full**\nmore"),
            Some(Full)
        );
        assert_eq!(p("Shader/pipeline cache (a: b): partial."), Some(Partial));
        assert_eq!(p("Shader/pipeline cache: unknown"), None);
        assert_eq!(p("no such line"), None);
        assert_eq!(p("Shader/pipeline cache (no colon) FULL"), None);
        assert_eq!(p(""), None);
    }

    #[test]
    fn the_releases_json_keeps_each_releases_notes_for_the_shader_line() {
        let release = |tag: &str, body: &str, extra: &str| {
            format!(
                r#"{{"tag_name":"{tag}","prerelease":true,"draft":false,"body":{},"assets":[{{"name":"larp-{tag}-windows-amd-FULL.zip","size":1,"browser_download_url":"https://example.invalid/x","digest":"sha256:{}"}}]{extra}}}"#,
                serde_json::to_string(body).expect("json"),
                "a".repeat(64)
            )
        };
        let json = format!(
            "[{},{},{},{}]",
            release("v1.1.5-amd", "Shader/pipeline cache (x): NONE", ""),
            release("v1.1.4-amd", "**Shader/pipeline cache (y): FULL**", ""),
            // A draft is not in the history.
            r#"{"tag_name":"v1.1.9-amd","draft":true,"body":"Shader/pipeline cache (z): FULL","assets":[]}"#,
            release("v1.1.2-amd", "", "")
        );
        let info = release::pick_release(&json, Flavor::Amd, false).expect("a release");
        assert_eq!(info.tag, "v1.1.5-amd");
        let history: Vec<(&str, Option<ShaderCache>)> = info
            .history
            .iter()
            .map(|n| (n.tag.as_str(), n.shader))
            .collect();
        assert_eq!(
            history,
            [
                ("v1.1.5-amd", Some(ShaderCache::None)),
                ("v1.1.4-amd", Some(ShaderCache::Full)),
                ("v1.1.2-amd", None),
            ]
        );
        assert_eq!(
            release::shader_line(&info.history, "v1.1.2-amd"),
            Some("First launch after updating recompiles all shaders (a few minutes)")
        );
    }

    // -- drawing ---------------------------------------------------------------

    fn texts(mut run: impl FnMut(&egui::Context)) -> Vec<String> {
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
        let mut output = egui::FullOutput::default();
        for _ in 0..3 {
            output = ctx.run_ui(egui::RawInput::default(), |ui| run(ui.ctx()));
            output.textures_delta.clear();
        }
        let mut lines = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut lines);
        }
        lines
    }

    #[test]
    fn the_larp_popup_names_the_versions_the_shader_effect_and_the_three_buttons() {
        let mut settings = settings();
        let mut state = PopupState::default();
        let mut updater = SelfUpdater::new(std::path::PathBuf::from("emu-launcher.exe"));
        let mut install = InstallState::default();
        install.vendor = Some(crate::settings::GpuVendor::Amd);
        install.installed = Some(installed("v1.1.2-amd"));
        install.latest = Some(larp_release(
            "v1.1.5-amd",
            vec![
                note("v1.1.5-amd", Some(ShaderCache::None)),
                note("v1.1.4-amd", Some(ShaderCache::Full)),
            ],
        ));
        let lines = texts(|ctx| {
            show(
                ctx,
                &mut state,
                &mut settings,
                &mut updater,
                &mut install,
                false,
            );
        });
        assert!(
            lines.iter().any(|l| l == "larp update available"),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l == "larp v1.1.5-amd is available (you have v1.1.2-amd)"),
            "{lines:?}"
        );
        assert!(lines.iter().any(|l| l == "What's new"), "{lines:?}");
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("First launch after updating recompiles all shaders")),
            "{lines:?}"
        );
        for button in ["Update now", "Later", "Skip this version"] {
            assert!(lines.iter().any(|l| l == button), "{button}: {lines:?}");
        }
        // Blocked (a launch runs): nothing.
        let lines = texts(|ctx| {
            show(
                ctx,
                &mut state,
                &mut settings,
                &mut updater,
                &mut install,
                true,
            );
        });
        assert!(
            !lines.iter().any(|l| l == "larp update available"),
            "{lines:?}"
        );
        // The launcher's own update comes first when both are on offer.
        updater.available = Some(launcher("v0.2.0"));
        let lines = texts(|ctx| {
            show(
                ctx,
                &mut state,
                &mut settings,
                &mut updater,
                &mut install,
                false,
            );
        });
        assert!(
            lines.iter().any(|l| l == "emu launcher update available"),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|l| l
                == &format!(
                    "emu launcher v0.2.0 is available (you have v{})",
                    self_update::CURRENT_VERSION
                )),
            "{lines:?}"
        );
        assert!(lines.iter().any(|l| l == "Update & restart"), "{lines:?}");
        assert!(
            !lines.iter().any(|l| l == "larp update available"),
            "one at a time: {lines:?}"
        );
        // Skipped: neither shows.
        settings.launcher_skipped_tag = Some("v0.2.0".into());
        settings.larp_skipped_tag = Some("v1.1.5-amd".into());
        let lines = texts(|ctx| {
            show(
                ctx,
                &mut state,
                &mut settings,
                &mut updater,
                &mut install,
                false,
            );
        });
        assert!(
            !lines.iter().any(|l| l.ends_with("update available")),
            "{lines:?}"
        );
    }

    #[test]
    fn the_saves_note_does_not_hold_the_popup_back_and_a_first_install_gets_none() {
        let mut settings = settings();
        let mut state = PopupState::default();
        let mut updater = SelfUpdater::new(std::path::PathBuf::from("emu-launcher.exe"));
        let mut install = InstallState::default();
        install.vendor = Some(crate::settings::GpuVendor::Amd);
        install.installed = Some(installed("v1.1.2-amd"));
        install.latest = Some(larp_release("v1.1.5-amd", Vec::new()));
        // The merge note is unseen: the pop-up shows all the same.
        settings.saves_merged_from = Some("D:\\old\\data".into());
        assert!(crate::saves::merge_note(&settings).is_some());
        let lines = texts(|ctx| {
            show(
                ctx,
                &mut state,
                &mut settings,
                &mut updater,
                &mut install,
                false,
            );
        });
        assert!(
            lines.iter().any(|l| l == "larp update available"),
            "{lines:?}"
        );
        // Nothing installed: that is an install, offered on the Setup tab only.
        install.installed = None;
        assert!(larp_offer(&install, &settings).is_none());
    }

    #[test]
    fn an_unseen_saves_note_does_not_block_either_popup_but_a_running_launch_does() {
        let mut settings = settings();
        settings.saves_merged_from = Some("D:\\old\\data".into());
        assert!(
            crate::saves::merge_note(&settings).is_some(),
            "the note is pending"
        );
        let state = PopupState::default();
        // The launcher's update, then larp's: both are picked.
        assert_eq!(
            pick(
                &state,
                &settings,
                Some("v0.3.3"),
                Some("v1.1.5-amd"),
                None,
                false
            ),
            Some(Kind::Launcher)
        );
        assert_eq!(
            pick(&state, &settings, None, Some("v1.1.5-amd"), None, false),
            Some(Kind::Larp)
        );
        // A launch that runs still blocks them.
        assert_eq!(
            pick(
                &state,
                &settings,
                Some("v0.3.3"),
                Some("v1.1.5-amd"),
                None,
                true
            ),
            None
        );
        // Drawn: the launcher's pop-up shows while the note is pending.
        let mut state = PopupState::default();
        let mut updater = SelfUpdater::new(std::path::PathBuf::from("emu-launcher.exe"));
        updater.available = Some(launcher("v0.3.3"));
        let mut install = InstallState::default();
        let lines = texts(|ctx| {
            show(
                ctx,
                &mut state,
                &mut settings,
                &mut updater,
                &mut install,
                false,
            );
        });
        assert!(
            lines.iter().any(|l| l == "emu launcher update available"),
            "{lines:?}"
        );
        let lines = texts(|ctx| {
            show(
                ctx,
                &mut state,
                &mut settings,
                &mut updater,
                &mut install,
                true,
            );
        });
        assert!(
            !lines.iter().any(|l| l.ends_with("update available")),
            "{lines:?}"
        );
    }
}
