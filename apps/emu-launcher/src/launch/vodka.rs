//! Both editions use `run <game> --execute` from VODKA's home, and
//! the larp environment it is given (its saves, its cache, the display mode,
//! and the runtime folders beside `vodka.exe`).
//!
//! VODKA is configured through larp's `LARP_*` variables, but the user's larp
//! flags (Settings -> Flags) are larp's catalog (its AMD-only `LARP_HOST_MAX_WAVE`
//! and the like): none of them is applied here, and none is removed.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use super::LaunchSpec;
use crate::settings::Settings;
use crate::vodka_release::{active_install, programs, release_name, runtimes_ready};

/// What the VODKA launch says when `vodka.exe` is not in the home.
pub const NOT_INSTALLED: &str = "VODKA is not installed.";

/// What it says when the Direct3D 12 runtime is not beside `vodka.exe`.
pub const RUNTIMES_MISSING: &str = "VODKA's runtimes are missing: download them first.";

/// The user's own values of the variables a VODKA launch adds on its own; a
/// set and not blank one is the user's choice and is left alone.
#[derive(Debug, Default, Clone, Copy)]
pub struct Inherited<'a> {
    pub data_dir: Option<&'a OsStr>,
    pub cache_dir: Option<&'a OsStr>,
    pub game_dir: Option<&'a OsStr>,
    pub dlss_path: Option<&'a OsStr>,
    pub streamline_dir: Option<&'a OsStr>,
    pub mfg_unlocker: Option<&'a OsStr>,
    pub fsr_path: Option<&'a OsStr>,
    pub frame_rate: Option<&'a OsStr>,
}

/// Whether the user's own value counts: set and not blank.
fn user_set(value: Option<&OsStr>) -> bool {
    value.is_some_and(|value| !value.to_string_lossy().trim().is_empty())
}

/// The VODKA launch of these settings: its home, the machine's shared save
/// folder and the launcher's own environment.
pub fn spec(settings: &Settings) -> anyhow::Result<LaunchSpec> {
    let var = |name: &str| std::env::var_os(name);
    let (
        data_dir,
        cache_dir,
        game_dir,
        dlss_path,
        streamline_dir,
        mfg_unlocker,
        fsr_path,
        frame_rate,
    ) = (
        var("LARP_DATA_DIR"),
        var("LARP_CACHE_DIR"),
        var("LARP_GAME_DIR"),
        var("LARP_DLSS_PATH"),
        var("LARP_STREAMLINE_DIR"),
        var("LARP_MFG_UNLOCKER"),
        var("LARP_FSR_PATH"),
        var("LARP_FRAME_RATE"),
    );
    spec_with_shared(
        settings,
        &settings.vodka_home_dir(),
        crate::settings::shared_saves_dir().as_deref(),
        &crate::settings::backups_dir(),
        &crate::saves::local_stamp(),
        &Inherited {
            data_dir: data_dir.as_deref(),
            cache_dir: cache_dir.as_deref(),
            game_dir: game_dir.as_deref(),
            dlss_path: dlss_path.as_deref(),
            streamline_dir: streamline_dir.as_deref(),
            mfg_unlocker: mfg_unlocker.as_deref(),
            fsr_path: fsr_path.as_deref(),
            frame_rate: frame_rate.as_deref(),
        },
    )
}

/// Prepares VODKA's isolated `<home>\data` directory (with live save junctions
/// into `shared_saves`, falling back to `shared_saves` directly if needed) and
/// builds the launch specification.
pub fn spec_with_shared(
    settings: &Settings,
    home: &Path,
    shared_saves: Option<&Path>,
    backups: &Path,
    stamp: &str,
    inherited: &Inherited<'_>,
) -> anyhow::Result<LaunchSpec> {
    let mut built = spec_in(settings, home, None, inherited)?;
    if !user_set(inherited.data_dir)
        && let Some(shared) = shared_saves
    {
        let game = settings.resolved_game_exe();
        let title_ids = crate::saves::title_ids_for_game(game.as_deref(), shared);
        let port_data = crate::saves::prepare_port_data_dir(
            &home.join("data"),
            shared,
            &title_ids,
            backups,
            stamp,
        );
        built.env.insert(
            0,
            (
                "LARP_DATA_DIR".to_string(),
                port_data.data_dir.display().to_string(),
            ),
        );
        if let Some(note) = port_data.note {
            built.log_header.push(note);
        }
    }
    Ok(built)
}

/// [`spec`] with VODKA's home, the resolved data folder (`None`: there is none)
/// and the user's own variables given (pure: performs no disk writes).
///
/// - The program is the installed edition's executable, the working folder the home, the
///   arguments `run <game> --execute` and the Series S console argument
///   ([`crate::settings::LarpOptions::to_args`]).
/// - The environment, in this order: `LARP_DATA_DIR` (VODKA's isolated
///   `<home>\data` with live junctions to the shared save folder, or the shared
///   save folder on fallback), then `LARP_CACHE_DIR` (`<home>\cache`: VODKA's
///   shader translator is not larp's, so it never shares larp's cache), the
///   display mode and `LARP_LOG=warn` with quiet logs
///   ([`crate::settings::LarpOptions::to_env`]), then the runtimes beside
///   `vodka.exe` that are there: `LARP_DLSS_PATH` (`<home>\dlss`),
///   `LARP_STREAMLINE_DIR` (`<home>\streamline`), `LARP_MFG_UNLOCKER`
///   (`<home>\mfg\MFGUnlocker.dll`) and `LARP_FSR_PATH` (`<home>\fsr`). A
///   variable the user has set (not blank) is theirs and is
///   not added.
/// - No larp flag of the user's is applied.
///
/// An error when VODKA is not installed, no game is chosen, or the Direct3D 12
/// runtime is missing (`scripts\get-runtimes.ps1` fetches it).
pub fn spec_in(
    settings: &Settings,
    home: &Path,
    data_dir: Option<&Path>,
    inherited: &Inherited<'_>,
) -> anyhow::Result<LaunchSpec> {
    let (program, _) = programs(home);
    if !program.is_file() {
        anyhow::bail!(NOT_INSTALLED);
    }
    let game = settings
        .resolved_game_exe()
        .ok_or_else(|| anyhow::anyhow!("No game executable selected."))?;
    if !runtimes_ready(home) {
        anyhow::bail!(RUNTIMES_MISSING);
    }
    let mut env: Vec<(String, String)> = Vec::new();
    if !user_set(inherited.data_dir)
        && let Some(data) = data_dir
    {
        env.push(("LARP_DATA_DIR".to_string(), data.display().to_string()));
    }
    if !user_set(inherited.cache_dir) {
        env.push((
            "LARP_CACHE_DIR".to_string(),
            home.join("cache").display().to_string(),
        ));
    }
    env.extend(settings.larp.to_env());
    if !user_set(inherited.game_dir)
        && let Some(game_root) =
            crate::settings::resolve_game_root(&game, settings.game_dir.as_deref())
    {
        env.push(("LARP_GAME_DIR".to_string(), game_root.display().to_string()));
    }
    if !user_set(inherited.frame_rate)
        && let Some(rate) = settings.port_frame_rate_high("vodka")
    {
        env.push(("LARP_FRAME_RATE".to_string(), rate.to_string()));
    }
    // The runtimes the script put beside vodka.exe: a folder each, and the
    // one file of the frame generation unlocker.
    let runtimes: [(&str, Option<&OsStr>, PathBuf, bool); 4] = [
        (
            "LARP_DLSS_PATH",
            inherited.dlss_path,
            home.join("dlss"),
            home.join("dlss").is_dir(),
        ),
        (
            "LARP_STREAMLINE_DIR",
            inherited.streamline_dir,
            home.join("streamline"),
            home.join("streamline").is_dir(),
        ),
        (
            "LARP_MFG_UNLOCKER",
            inherited.mfg_unlocker,
            home.join("mfg").join("MFGUnlocker.dll"),
            home.join("mfg").join("MFGUnlocker.dll").is_file(),
        ),
        (
            "LARP_FSR_PATH",
            inherited.fsr_path,
            home.join("fsr"),
            home.join("fsr").is_dir(),
        ),
    ];
    for (name, user, path, there) in runtimes {
        if there && !user_set(user) {
            env.push((name.to_string(), path.display().to_string()));
        }
    }
    let mut args = vec![
        "run".to_string(),
        game.display().to_string(),
        "--execute".to_string(),
    ];
    args.extend(settings.larp.to_args());
    let version = active_install(home).map_or_else(
        || "VODKA version unknown".to_string(),
        |installed| release_name(&installed.tag),
    );
    Ok(LaunchSpec {
        program,
        args,
        cwd: home.to_path_buf(),
        env,
        env_remove: Vec::new(),
        log_header: vec![format!("{version} in {}", home.display())],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{LarpDisplay, LarpOptions, LarpProfile, LarpTextures};
    use crate::vodka_release::{VodkaInstalled, write_marker};

    /// A VODKA home with `vodka.exe` and the D3D12 runtime, a game folder with
    /// the title's exe, and settings that point at that game.
    fn fixture() -> (tempfile::TempDir, Settings, PathBuf) {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("vodka");
        std::fs::create_dir_all(home.join("D3D12")).expect("the runtime folder");
        std::fs::write(home.join("vodka.exe"), b"MZ").expect("an exe");
        std::fs::write(home.join("D3D12").join("D3D12Core.dll"), b"MZ").expect("a dll");
        let game = dir.path().join("game");
        std::fs::create_dir_all(&game).expect("the game folder");
        std::fs::write(game.join("game_scarlett_master.exe"), b"MZ").expect("a game");
        let settings = Settings {
            game_dir: Some(game),
            vodka_home: Some(home.clone()),
            ..Default::default()
        };
        (dir, settings, home)
    }

    fn shared() -> PathBuf {
        PathBuf::from(r"C:\Users\someone\AppData\Local\larp\data")
    }

    fn make(path: &Path, content: &str) {
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("folder");
        std::fs::write(path, content).expect("a file");
    }

    fn env(pairs: &[(&str, String)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect()
    }

    fn spec_of(settings: &Settings, home: &Path) -> anyhow::Result<LaunchSpec> {
        spec_in(settings, home, Some(&shared()), &Inherited::default())
    }

    /// What a launch that must fail says (`LaunchSpec` has no `Debug`, so
    /// `expect_err` is not there).
    fn error_of(result: anyhow::Result<LaunchSpec>) -> String {
        match result {
            Ok(_) => panic!("the launch should have failed"),
            Err(error) => error.to_string(),
        }
    }

    #[test]
    fn continued_takes_precedence_over_both_old_programs_and_keeps_launch_options() {
        let (_dir, settings, home) = fixture();
        let original = spec_of(&settings, &home).unwrap();
        for name in [
            "vodka-launcher.exe",
            "vodka-continued.exe",
            "vodka-continued-launcher.exe",
        ] {
            make(&home.join(name), "MZ");
        }
        let new = spec_of(&settings, &home).unwrap();
        assert_eq!(new.program, home.join("vodka-continued.exe"));
        assert_eq!(programs(&home).1, home.join("vodka-continued-launcher.exe"));
        assert_eq!(new.args, original.args);
        assert_eq!(new.env, original.env);
        assert_eq!(new.cwd, original.cwd);
    }

    #[test]
    fn the_command_is_vodka_exe_run_the_game_execute_from_the_home() {
        let (dir, mut settings, home) = fixture();
        let game = dir.path().join("game").join("game_scarlett_master.exe");
        let made = spec_of(&settings, &home).expect("a spec");
        assert_eq!(made.program, home.join("vodka.exe"));
        assert_eq!(made.cwd, home);
        assert_eq!(
            made.args,
            [
                "run".to_string(),
                game.display().to_string(),
                "--execute".to_string()
            ]
        );
        assert!(made.env_remove.is_empty());
        // Series S adds the console, the optimized textures nothing.
        settings.larp.profile = LarpProfile::SeriesS;
        settings.larp.textures = LarpTextures::Optimized;
        let made = spec_of(&settings, &home).expect("a spec");
        assert_eq!(
            made.args,
            [
                "run".to_string(),
                game.display().to_string(),
                "--execute".to_string(),
                "--console".to_string(),
                "series-s".to_string(),
            ]
        );
        settings.larp.profile = LarpProfile::SeriesX;
        let made = spec_of(&settings, &home).expect("a spec");
        assert_eq!(made.args.len(), 3);
        assert!(!made.args.iter().any(|arg| arg == "--stream-budget"));
    }

    #[test]
    fn the_environment_is_the_saves_the_cache_the_display_and_the_runtimes_in_order() {
        let (_dir, mut settings, home) = fixture();
        settings.larp.display = LarpDisplay::Windowed;
        settings.larp.quiet_logs = true;
        for (path, content) in [
            ("dlss/nvngx_dlss.dll", "dlss"),
            ("streamline/sl.interposer.dll", "sl"),
            ("mfg/MFGUnlocker.dll", "mfg"),
            ("fsr/amd_fidelityfx_loader_dx12.dll", "fsr"),
        ] {
            make(&home.join(path), content);
        }
        let made = spec_of(&settings, &home).expect("a spec");
        let at = |name: &str| home.join(name).display().to_string();
        let game_dir = settings.game_dir.as_ref().expect("game dir");
        assert_eq!(
            made.env,
            env(&[
                ("LARP_DATA_DIR", shared().display().to_string()),
                ("LARP_CACHE_DIR", at("cache")),
                ("LARP_DISPLAY_MODE", "windowed".to_string()),
                ("LARP_LOG", "warn".to_string()),
                ("LARP_GAME_DIR", game_dir.display().to_string()),
                ("LARP_DLSS_PATH", at("dlss")),
                ("LARP_STREAMLINE_DIR", at("streamline")),
                (
                    "LARP_MFG_UNLOCKER",
                    home.join("mfg")
                        .join("MFGUnlocker.dll")
                        .display()
                        .to_string()
                ),
                ("LARP_FSR_PATH", at("fsr")),
            ])
        );
        // The launcher's own two options are larp's helper's values.
        assert_eq!(made.env[2..4], settings.larp.to_env()[..]);
    }

    #[test]
    fn a_runtime_that_is_not_there_is_not_passed() {
        let (_dir, mut settings, home) = fixture();
        settings.larp = LarpOptions::default();
        // None of the optional runtimes: only saves, cache, display and game dir.
        let made = spec_of(&settings, &home).expect("a spec");
        let names: Vec<&str> = made.env.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(
            names,
            [
                "LARP_DATA_DIR",
                "LARP_CACHE_DIR",
                "LARP_DISPLAY_MODE",
                "LARP_GAME_DIR"
            ]
        );
        // Each one alone shows up alone, and only for what it is: a folder
        // for three, the DLL for the unlocker (its folder alone is not it).
        let one = |setup: &dyn Fn(&Path), expected: &[&str]| {
            let (_dir, settings, home) = fixture();
            setup(&home);
            let made = spec_of(&settings, &home).expect("a spec");
            let extra: Vec<&str> = made.env[4..].iter().map(|(key, _)| key.as_str()).collect();
            assert_eq!(extra, expected);
        };
        one(
            &|home| make(&home.join("dlss").join("nvngx_dlss.dll"), "x"),
            &["LARP_DLSS_PATH"],
        );
        one(
            &|home| make(&home.join("streamline").join("sl.interposer.dll"), "x"),
            &["LARP_STREAMLINE_DIR"],
        );
        one(
            &|home| make(&home.join("mfg").join("MFGUnlocker.dll"), "x"),
            &["LARP_MFG_UNLOCKER"],
        );
        one(
            &|home| make(&home.join("fsr").join("loader.dll"), "x"),
            &["LARP_FSR_PATH"],
        );
        one(
            &|home| std::fs::create_dir_all(home.join("mfg")).expect("a folder"),
            &[],
        );
        one(
            &|home| make(&home.join("dlss"), "a file, not a folder"),
            &[],
        );
    }

    #[test]
    fn the_users_own_variables_are_left_alone() {
        let (_dir, settings, home) = fixture();
        for (path, content) in [
            ("dlss/nvngx_dlss.dll", "dlss"),
            ("streamline/sl.interposer.dll", "sl"),
            ("mfg/MFGUnlocker.dll", "mfg"),
            ("fsr/loader.dll", "fsr"),
        ] {
            make(&home.join(path), content);
        }
        let mine = OsStr::new(r"D:\mine");
        let made = spec_in(
            &settings,
            &home,
            Some(&shared()),
            &Inherited {
                data_dir: Some(mine),
                cache_dir: Some(mine),
                game_dir: Some(mine),
                dlss_path: Some(mine),
                streamline_dir: Some(mine),
                mfg_unlocker: Some(mine),
                fsr_path: Some(mine),
                frame_rate: Some(mine),
            },
        )
        .expect("a spec");
        let names: Vec<&str> = made.env.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(names, ["LARP_DISPLAY_MODE"], "all are the user's");
        // A blank value is no choice: the launcher's own is passed.
        let blank = OsStr::new("  ");
        let empty = OsStr::new("");
        let made = spec_in(
            &settings,
            &home,
            Some(&shared()),
            &Inherited {
                data_dir: Some(blank),
                cache_dir: Some(empty),
                game_dir: Some(blank),
                dlss_path: Some(blank),
                ..Default::default()
            },
        )
        .expect("a spec");
        let names: Vec<&str> = made.env.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(
            names,
            [
                "LARP_DATA_DIR",
                "LARP_CACHE_DIR",
                "LARP_DISPLAY_MODE",
                "LARP_GAME_DIR",
                "LARP_DLSS_PATH",
                "LARP_STREAMLINE_DIR",
                "LARP_MFG_UNLOCKER",
                "LARP_FSR_PATH"
            ]
        );
        // No shared folder on this machine: no data folder is passed at all.
        let made = spec_in(&settings, &home, None, &Inherited::default()).expect("a spec");
        assert!(made.env.iter().all(|(key, _)| key != "LARP_DATA_DIR"));
    }

    #[test]
    fn the_users_larp_flags_are_not_applied() {
        let (_dir, mut settings, home) = fixture();
        settings
            .larp_flags
            .insert("LARP_HOST_MAX_WAVE".into(), "32".into());
        settings
            .larp_flags
            .insert("LARP_SHADER_REPLACE".into(), r"D:\shaders".into());
        settings.larp_flags_off.insert("LARP_FSR_PATH".into());
        settings.larp_flags_off.insert("LARP_CACHE_DIR".into());
        make(&home.join("fsr").join("loader.dll"), "fsr");
        let without_flags = Settings {
            larp_flags: Default::default(),
            larp_flags_off: Default::default(),
            ..settings.clone()
        };
        let plain = spec_of(&without_flags, &home).expect("a spec");
        let made = spec_of(&settings, &home).expect("a spec");
        assert_eq!(made.env, plain.env, "the flags change nothing");
        assert!(made.env.iter().any(|(key, _)| key == "LARP_CACHE_DIR"));
        assert!(made.env.iter().any(|(key, _)| key == "LARP_FSR_PATH"));
        assert!(
            made.env
                .iter()
                .all(|(key, _)| key != "LARP_HOST_MAX_WAVE" && key != "LARP_SHADER_REPLACE")
        );
        assert!(made.env_remove.is_empty(), "no variable is taken away");
    }

    /// VODKA follows larp's display options: windowed or borderless, and the
    /// old stored "Fullscreen" (larp has no exclusive fullscreen) is borderless.
    #[test]
    fn the_display_mode_follows_the_larp_options() {
        let (_dir, mut settings, home) = fixture();
        for (display, expected) in [
            (LarpDisplay::Borderless, "borderless"),
            (LarpDisplay::Fullscreen, "borderless"),
            (LarpDisplay::Windowed, "windowed"),
        ] {
            settings.larp.display = display;
            let made = spec_of(&settings, &home).expect("a spec");
            let mode = made
                .env
                .iter()
                .find(|(key, _)| key == "LARP_DISPLAY_MODE")
                .map(|(_, value)| value.as_str());
            assert_eq!(mode, Some(expected), "{display:?}");
        }
    }

    /// The 120 and 240 caps are larp's: the VODKA launch does not pass `larp_frame_rate_high`,
    /// but passes its own per-port `port_frame_rate_high["vodka"]` when set.
    #[test]
    fn the_larp_frame_rate_cap_is_not_passed_to_vodka() {
        let (_dir, mut settings, home) = fixture();
        settings.larp_frame_rate_high = Some(120);
        let made = spec_of(&settings, &home).expect("a spec");
        assert!(made.env.iter().all(|(key, _)| key != "LARP_FRAME_RATE"));

        settings.set_port_frame_rate_high("vodka", Some(240));
        let made = spec_of(&settings, &home).expect("a spec");
        assert!(made
            .env
            .iter()
            .any(|(key, val)| key == "LARP_FRAME_RATE" && val == "240"));
    }

    #[test]
    fn a_missing_exe_game_or_runtime_is_an_error() {
        let (dir, settings, home) = fixture();
        // Not installed: no vodka.exe (a folder of that name is not it).
        let empty = dir.path().join("empty");
        std::fs::create_dir_all(empty.join("vodka.exe")).expect("a folder");
        for home in [empty, dir.path().join("nothing-here")] {
            assert_eq!(
                error_of(spec_of(&settings, &home)),
                "VODKA is not installed."
            );
        }
        // No game.
        let no_game = Settings {
            game_dir: None,
            ..settings.clone()
        };
        assert_eq!(
            error_of(spec_of(&no_game, &home)),
            "No game executable selected."
        );
        // No D3D12 runtime: other runtimes do not stand in for it.
        std::fs::remove_file(home.join("D3D12").join("D3D12Core.dll")).expect("removed");
        make(&home.join("dlss").join("nvngx_dlss.dll"), "dlss");
        assert_eq!(
            error_of(spec_of(&settings, &home)),
            "VODKA's runtimes are missing: download them first."
        );
        // The real entry point looks at the settings' own home the same way.
        let elsewhere = Settings {
            vodka_home: Some(dir.path().join("elsewhere")),
            ..settings
        };
        assert_eq!(error_of(spec(&elsewhere)), NOT_INSTALLED);
    }

    #[test]
    fn the_log_header_names_vodka_its_tag_and_the_home() {
        let (_dir, settings, home) = fixture();
        let made = spec_of(&settings, &home).expect("a spec");
        assert_eq!(
            made.log_header,
            [format!("VODKA version unknown in {}", home.display())]
        );
        write_marker(
            &home,
            &VodkaInstalled {
                tag: "v0.5.5".into(),
                sha256: "a".repeat(64),
                installed_at: 1_800_000_000,
            },
        )
        .expect("a marker");
        let made = spec_of(&settings, &home).expect("a spec");
        assert_eq!(
            made.log_header,
            [format!("VODKA v0.5.5 in {}", home.display())]
        );
    }

    #[test]
    fn spec_with_shared_creates_junctioned_vodka_data_dir_and_passes_it() {
        let (dir, settings, home) = fixture();
        let game = dir.path().join("game");
        std::fs::write(
            game.join("MicrosoftGame.Config"),
            "<Game><TitleId>7952987A</TitleId></Game>",
        )
        .expect("config");
        let shared = dir.path().join("shared");
        let backups = dir.path().join("backups");

        let made = spec_with_shared(
            &settings,
            &home,
            Some(&shared),
            &backups,
            "20261212-160000",
            &Inherited::default(),
        )
        .expect("spec");

        let expected_data = home.join("data");
        assert_eq!(
            made.env[0],
            ("LARP_DATA_DIR".to_string(), expected_data.display().to_string())
        );
        // Writing a save inside <vodka_home>\data lands in shared saves.
        let save_file = expected_data.join("7952987A").join("saves").join("slot0");
        std::fs::write(&save_file, b"vodka-save").expect("write");
        assert_eq!(
            std::fs::read(shared.join("7952987A").join("saves").join("slot0"))
                .expect("shared read"),
            b"vodka-save"
        );

        // User-supplied LARP_DATA_DIR wins and skips preparing <vodka_home>\data.
        let (dir2, settings2, home2) = fixture();
        let shared2 = dir2.path().join("shared");
        let mine = OsStr::new(r"D:\custom-vodka-data");
        let made2 = spec_with_shared(
            &settings2,
            &home2,
            Some(&shared2),
            &backups,
            "20261212-160001",
            &Inherited {
                data_dir: Some(mine),
                ..Default::default()
            },
        )
        .expect("spec2");
        assert!(made2.env.iter().all(|(k, _)| k != "LARP_DATA_DIR"));
        assert!(!home2.join("data").exists());
    }
}
