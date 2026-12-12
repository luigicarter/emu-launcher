//! Generic launch builder for first-class community ports (`Darner`,
//! `larp-amd`, `MiniXS`), using each port's own env var prefix, isolated
//! `<home>\data` with live NTFS save junctions, and per-port `<home>\cache`.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use super::LaunchSpec;
use crate::port_release::read_installed;
use crate::ports::{self, PortId};
use crate::settings::Settings;

/// User-inherited environment overrides for one port launch. A set and
/// non-blank value is respected and never overwritten.
#[derive(Debug, Default, Clone, Copy)]
pub struct Inherited<'a> {
    pub data_dir: Option<&'a OsStr>,
    pub cache_dir: Option<&'a OsStr>,
    pub game_dir: Option<&'a OsStr>,
    pub dlss_path: Option<&'a OsStr>,
    pub streamline_dir: Option<&'a OsStr>,
    pub mfg_unlocker: Option<&'a OsStr>,
    pub fsr_path: Option<&'a OsStr>,
    pub shader_replace: Option<&'a OsStr>,
    pub frame_rate: Option<&'a OsStr>,
}

fn user_set(value: Option<&OsStr>) -> bool {
    value.is_some_and(|value| !value.to_string_lossy().trim().is_empty())
}

fn find_dir(roots: &[PathBuf], child: &str) -> Option<PathBuf> {
    roots
        .iter()
        .map(|root| root.join(child))
        .find(|path| path.is_dir())
}

fn find_file(roots: &[PathBuf], segments: &[&str]) -> Option<PathBuf> {
    roots
        .iter()
        .map(|root| segments.iter().fold(root.clone(), |p, seg| p.join(seg)))
        .find(|path| path.is_file())
}

/// Builds the launch specification for `port` from `settings` and the process
/// environment, preparing isolated save junctions and `<home>\cache`.
pub fn spec(port: PortId, settings: &Settings) -> anyhow::Result<LaunchSpec> {
    let meta = ports::spec(port);
    let var = |name: &str| std::env::var_os(name);
    let (
        data_dir,
        cache_dir,
        game_dir,
        dlss_path,
        streamline_dir,
        mfg_unlocker,
        fsr_path,
        shader_replace,
        frame_rate,
    ) = (
        var(meta.data_dir_env),
        var(meta.cache_dir_env),
        var(meta.game_dir_env),
        var(meta.dlss_path_env),
        var(meta.streamline_dir_env),
        var(meta.mfg_unlocker_env),
        var(meta.fsr_path_env),
        var(meta.shader_replace_env),
        var(meta.frame_rate_env),
    );
    spec_with_shared(
        port,
        settings,
        &settings.port_home_dir(port),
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
            shader_replace: shader_replace.as_deref(),
            frame_rate: frame_rate.as_deref(),
        },
    )
}

/// Prepares `port`'s `<home>\cache` and isolated `<home>\data` (with live save
/// junctions into `shared_saves`, falling back to `shared_saves` if needed)
/// and returns the resulting [`LaunchSpec`].
pub fn spec_with_shared(
    port: PortId,
    settings: &Settings,
    home: &Path,
    shared_saves: Option<&Path>,
    backups: &Path,
    stamp: &str,
    inherited: &Inherited<'_>,
) -> anyhow::Result<LaunchSpec> {
    let mut built = spec_in(port, settings, home, None, inherited)?;
    let meta = ports::spec(port);
    if !user_set(inherited.cache_dir) {
        let _ = std::fs::create_dir_all(home.join("cache"));
    }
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
                meta.data_dir_env.to_string(),
                port_data.data_dir.display().to_string(),
            ),
        );
        if let Some(note) = port_data.note {
            built.log_header.push(note);
        }
    }
    Ok(built)
}

/// Pure launch specification builder (performs no disk writes).
pub fn spec_in(
    port: PortId,
    settings: &Settings,
    home: &Path,
    data_dir: Option<&Path>,
    inherited: &Inherited<'_>,
) -> anyhow::Result<LaunchSpec> {
    let meta = ports::spec(port);
    let program = home.join(meta.exe_rel_path);
    if !program.is_file() {
        anyhow::bail!("{} is not installed.", meta.display_name);
    }
    let game = settings
        .resolved_game_exe()
        .ok_or_else(|| anyhow::anyhow!("No game executable selected."))?;
    if !ports::runtimes_ready(port, home) {
        anyhow::bail!(
            "{}'s Direct3D 12 runtime (D3D12\\D3D12Core.dll) is missing: download or install runtimes first.",
            meta.display_name
        );
    }

    let mut env: Vec<(String, String)> = Vec::new();
    if !user_set(inherited.data_dir)
        && let Some(data) = data_dir
    {
        env.push((
            meta.data_dir_env.to_string(),
            data.display().to_string(),
        ));
    }
    if !user_set(inherited.cache_dir) {
        env.push((
            meta.cache_dir_env.to_string(),
            home.join("cache").display().to_string(),
        ));
    }
    env.push((
        meta.display_mode_env.to_string(),
        settings.larp.display.env_value().to_string(),
    ));
    if settings.larp.quiet_logs {
        env.push((meta.log_level_env.to_string(), "warn".to_string()));
    }
    if !user_set(inherited.game_dir)
        && let Some(game_root) =
            crate::settings::resolve_game_root(&game, settings.game_dir.as_deref())
    {
        env.push((
            meta.game_dir_env.to_string(),
            game_root.display().to_string(),
        ));
    }
    if !user_set(inherited.frame_rate)
        && let Some(rate) = settings.port_frame_rate_high(port.id())
    {
        env.push((meta.frame_rate_env.to_string(), rate.to_string()));
    }

    let exe_dir = ports::exe_dir(port, home);
    let mut search_roots = vec![exe_dir];
    if search_roots[0] != home {
        search_roots.push(home.to_path_buf());
    }

    let optional_paths = [
        (
            meta.dlss_path_env,
            inherited.dlss_path,
            find_dir(&search_roots, "dlss"),
        ),
        (
            meta.streamline_dir_env,
            inherited.streamline_dir,
            find_dir(&search_roots, "streamline"),
        ),
        (
            meta.mfg_unlocker_env,
            inherited.mfg_unlocker,
            find_file(&search_roots, &["mfg", "MFGUnlocker.dll"]),
        ),
        (
            meta.fsr_path_env,
            inherited.fsr_path,
            find_dir(&search_roots, "fsr"),
        ),
        (
            meta.shader_replace_env,
            inherited.shader_replace,
            find_dir(&search_roots, "shader-replace"),
        ),
    ];
    for (name, user, detected) in optional_paths {
        if !user_set(user)
            && let Some(path) = detected
        {
            env.push((name.to_string(), path.display().to_string()));
        }
    }

    let mut args = vec![
        "run".to_string(),
        game.display().to_string(),
        "--execute".to_string(),
    ];
    args.extend(settings.larp.to_args());

    let version = read_installed(meta.release, home)
        .map_or_else(|| "version unknown".to_string(), |installed| installed.tag);
    Ok(LaunchSpec {
        program,
        args,
        cwd: home.to_path_buf(),
        env,
        env_remove: Vec::new(),
        log_header: vec![format!("{} {version} in {}", meta.display_name, home.display())],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::port_release::{PortInstalled, write_marker};
    use crate::settings::{LarpDisplay, LarpProfile};

    fn fixture_game(dir: &Path) -> (PathBuf, PathBuf) {
        let game_dir = dir.join("game");
        std::fs::create_dir_all(&game_dir).expect("game dir");
        let game_exe = game_dir.join("game_scarlett_master.exe");
        std::fs::write(&game_exe, b"MZ").expect("game exe");
        std::fs::write(
            game_dir.join("MicrosoftGame.Config"),
            r#"<Game><TitleId>7952987A</TitleId></Game>"#,
        )
        .expect("config");
        (game_dir, game_exe)
    }

    fn setup_port(root: &Path, port: PortId, with_d3d12: bool) -> PathBuf {
        let meta = ports::spec(port);
        let home = root.join(port.id());
        let exe = home.join(meta.exe_rel_path);
        std::fs::create_dir_all(exe.parent().expect("parent")).expect("exe dir");
        std::fs::write(&exe, b"MZ").expect("exe");
        if with_d3d12 {
            let d3d12 = exe.parent().expect("parent").join("D3D12");
            std::fs::create_dir_all(&d3d12).expect("d3d12");
            std::fs::write(d3d12.join("D3D12Core.dll"), b"MZ").expect("dll");
        }
        write_marker(
            meta.release,
            &home,
            &PortInstalled {
                tag: "v1.0.0".into(),
                sha256: "a".repeat(64),
                installed_at: 1_800_000_000,
                published: String::new(),
            },
        )
        .expect("marker");
        home
    }

    fn find_env<'a>(spec: &'a LaunchSpec, key: &str) -> Option<&'a str> {
        spec.env
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn spec_in_builds_expected_program_args_and_env_for_darner_larp_amd_and_minixs() {
        let tmp = tempfile::tempdir().expect("temp");
        let (game_dir, game_exe) = fixture_game(tmp.path());
        let shared = tmp.path().join("shared_saves");

        let darner_home = setup_port(tmp.path(), PortId::Darner, false);
        let larp_amd_home = setup_port(tmp.path(), PortId::LarpAmd, true);
        let minixs_home = setup_port(tmp.path(), PortId::MiniXs, true);

        // Optional runtime folders: in home for Darner/MiniXS, in bin\ for larp-amd.
        std::fs::create_dir_all(darner_home.join("fsr")).expect("darner fsr");
        std::fs::create_dir_all(larp_amd_home.join("bin").join("shader-replace")).expect("shaders");
        std::fs::create_dir_all(minixs_home.join("mfg")).expect("minixs mfg dir");
        std::fs::write(minixs_home.join("mfg").join("MFGUnlocker.dll"), b"dll").expect("mfg");

        let mut settings = Settings {
            game_dir: Some(game_dir),
            darner_home: Some(darner_home.clone()),
            larp_amd_home: Some(larp_amd_home.clone()),
            minixs_home: Some(minixs_home.clone()),
            ..Default::default()
        };
        settings.larp.display = LarpDisplay::Windowed;
        settings.larp.profile = LarpProfile::SeriesS;
        settings.larp.quiet_logs = true;

        let d = spec_in(PortId::Darner, &settings, &darner_home, Some(&shared), &Inherited::default())
            .expect("darner spec");
        assert_eq!(d.program, darner_home.join("darner.exe"));
        assert_eq!(d.cwd, darner_home);
        assert_eq!(
            d.args,
            [
                "run",
                &game_exe.display().to_string(),
                "--execute",
                "--console",
                "series-s"
            ]
        );
        assert_eq!(find_env(&d, "DARNER_DATA_DIR"), Some(shared.to_string_lossy().as_ref()));
        assert_eq!(
            find_env(&d, "DARNER_CACHE_DIR"),
            Some(darner_home.join("cache").to_string_lossy().as_ref())
        );
        assert_eq!(
            find_env(&d, "DARNER_GAME_DIR"),
            Some(settings.game_dir.as_ref().unwrap().to_string_lossy().as_ref())
        );
        assert_eq!(find_env(&d, "DARNER_DISPLAY_MODE"), Some("windowed"));
        assert_eq!(find_env(&d, "DARNER_LOG"), Some("warn"));
        assert_eq!(
            find_env(&d, "DARNER_FSR_PATH"),
            Some(darner_home.join("fsr").to_string_lossy().as_ref())
        );
        assert!(d.log_header[0].contains("Darner v1.0.0"));

        let la = spec_in(PortId::LarpAmd, &settings, &larp_amd_home, Some(&shared), &Inherited::default())
            .expect("larp-amd spec");
        assert_eq!(la.program, larp_amd_home.join("bin").join("larp.exe"));
        assert_eq!(la.cwd, larp_amd_home);
        assert_eq!(find_env(&la, "LARP_DATA_DIR"), Some(shared.to_string_lossy().as_ref()));
        assert_eq!(
            find_env(&la, "LARP_CACHE_DIR"),
            Some(larp_amd_home.join("cache").to_string_lossy().as_ref())
        );
        assert_eq!(
            find_env(&la, "LARP_SHADER_REPLACE"),
            Some(
                larp_amd_home
                    .join("bin")
                    .join("shader-replace")
                    .to_string_lossy()
                    .as_ref()
            )
        );

        let mx = spec_in(PortId::MiniXs, &settings, &minixs_home, Some(&shared), &Inherited::default())
            .expect("minixs spec");
        assert_eq!(mx.program, minixs_home.join("MiniXS.exe"));
        assert_eq!(find_env(&mx, "LARP_DATA_DIR"), Some(shared.to_string_lossy().as_ref()));
        assert_eq!(
            find_env(&mx, "LARP_GAME_DIR"),
            Some(settings.game_dir.as_ref().unwrap().to_string_lossy().as_ref())
        );
        // Port 120/240 FPS caps pass per-port env vars and leave other ports alone.
        settings.set_port_frame_rate_high("darner", Some(120));
        settings.set_port_frame_rate_high("minixs", Some(240));
        let d_fps = spec_in(PortId::Darner, &settings, &darner_home, Some(&shared), &Inherited::default())
            .expect("darner 120");
        assert_eq!(find_env(&d_fps, "DARNER_FRAME_RATE"), Some("120"));
        let la_fps = spec_in(PortId::LarpAmd, &settings, &larp_amd_home, Some(&shared), &Inherited::default())
            .expect("larp-amd no cap");
        assert_eq!(find_env(&la_fps, "LARP_FRAME_RATE"), None);
        let mx_fps = spec_in(PortId::MiniXs, &settings, &minixs_home, Some(&shared), &Inherited::default())
            .expect("minixs 240");
        assert_eq!(find_env(&mx_fps, "LARP_FRAME_RATE"), Some("240"));
        // User-set GAME_DIR and FRAME_RATE in environment are never overwritten.
        let mine = std::ffi::OsStr::new("custom");
        let inherited = Inherited {
            game_dir: Some(mine),
            frame_rate: Some(mine),
            ..Default::default()
        };
        let d_user = spec_in(PortId::Darner, &settings, &darner_home, Some(&shared), &inherited)
            .expect("darner inherited");
        assert_eq!(find_env(&d_user, "DARNER_GAME_DIR"), None);
        assert_eq!(find_env(&d_user, "DARNER_FRAME_RATE"), None);
        assert_eq!(
            find_env(&mx, "LARP_MFG_UNLOCKER"),
            Some(
                minixs_home
                    .join("mfg")
                    .join("MFGUnlocker.dll")
                    .to_string_lossy()
                    .as_ref()
            )
        );
    }

    #[test]
    fn spec_in_enforces_d3d12_when_required_and_respects_user_inherited_vars() {
        let tmp = tempfile::tempdir().expect("temp");
        let (game_dir, _) = fixture_game(tmp.path());
        let settings = Settings {
            game_dir: Some(game_dir),
            ..Default::default()
        };

        let minixs_no_d3d12 = setup_port(tmp.path(), PortId::MiniXs, false);
        assert!(
            spec_in(
                PortId::MiniXs,
                &settings,
                &minixs_no_d3d12,
                None,
                &Inherited::default()
            )
            .is_err()
        );

        let darner_home = setup_port(tmp.path(), PortId::Darner, false);
        std::fs::create_dir_all(darner_home.join("fsr")).expect("fsr");
        let custom = OsStr::new(r"D:\custom");
        let built = spec_in(
            PortId::Darner,
            &settings,
            &darner_home,
            Some(tmp.path()),
            &Inherited {
                data_dir: Some(custom),
                cache_dir: Some(custom),
                fsr_path: Some(custom),
                ..Default::default()
            },
        )
        .expect("spec");
        assert_eq!(find_env(&built, "DARNER_DATA_DIR"), None);
        assert_eq!(find_env(&built, "DARNER_CACHE_DIR"), None);
        assert_eq!(find_env(&built, "DARNER_FSR_PATH"), None);
    }

    #[test]
    fn live_junctions_share_saves_across_vodka_darner_larp_amd_and_minixs_with_isolated_ini() {
        let tmp = tempfile::tempdir().expect("temp");
        let (game_dir, _) = fixture_game(tmp.path());
        let shared = tmp.path().join("larp").join("data");
        let shared_title_saves = shared.join("7952987A").join("saves");
        std::fs::create_dir_all(&shared_title_saves).expect("shared saves");
        std::fs::write(shared_title_saves.join("slot0.bin"), b"initial-save").expect("seed save");
        let backups = tmp.path().join("backups");

        let vodka_home = tmp.path().join("vodka");
        std::fs::create_dir_all(vodka_home.join("D3D12")).expect("vodka d3d12");
        std::fs::write(vodka_home.join("vodka.exe"), b"MZ").expect("vodka");
        std::fs::write(vodka_home.join("D3D12").join("D3D12Core.dll"), b"MZ").expect("dll");

        let darner_home = setup_port(tmp.path(), PortId::Darner, false);
        let larp_amd_home = setup_port(tmp.path(), PortId::LarpAmd, true);
        let minixs_home = setup_port(tmp.path(), PortId::MiniXs, true);

        let settings = Settings {
            game_dir: Some(game_dir),
            vodka_home: Some(vodka_home.clone()),
            darner_home: Some(darner_home.clone()),
            larp_amd_home: Some(larp_amd_home.clone()),
            minixs_home: Some(minixs_home.clone()),
            ..Default::default()
        };

        let vodka_spec = crate::launch::vodka::spec_with_shared(
            &settings,
            &vodka_home,
            Some(&shared),
            &backups,
            "20261212-160000",
            &crate::launch::vodka::Inherited::default(),
        )
        .expect("vodka spec");
        let darner_spec = spec_with_shared(
            PortId::Darner,
            &settings,
            &darner_home,
            Some(&shared),
            &backups,
            "20261212-160000",
            &Inherited::default(),
        )
        .expect("darner spec");
        let larp_amd_spec = spec_with_shared(
            PortId::LarpAmd,
            &settings,
            &larp_amd_home,
            Some(&shared),
            &backups,
            "20261212-160000",
            &Inherited::default(),
        )
        .expect("larp-amd spec");
        let minixs_spec = spec_with_shared(
            PortId::MiniXs,
            &settings,
            &minixs_home,
            Some(&shared),
            &backups,
            "20261212-160000",
            &Inherited::default(),
        )
        .expect("minixs spec");

        let v_data = PathBuf::from(find_env(&vodka_spec, "LARP_DATA_DIR").expect("vodka data"));
        let d_data = PathBuf::from(find_env(&darner_spec, "DARNER_DATA_DIR").expect("darner data"));
        let la_data = PathBuf::from(find_env(&larp_amd_spec, "LARP_DATA_DIR").expect("larp-amd data"));
        let mx_data = PathBuf::from(find_env(&minixs_spec, "LARP_DATA_DIR").expect("minixs data"));

        // Every port keeps its own isolated data dir for settings.ini.
        assert_eq!(v_data, vodka_home.join("data"));
        assert_eq!(d_data, darner_home.join("data"));
        assert_eq!(la_data, larp_amd_home.join("data"));
        assert_eq!(mx_data, minixs_home.join("data"));

        // All four canonicalize `<data>\7952987A\saves` to the exact same shared saves folder.
        let canon_shared = std::fs::canonicalize(&shared_title_saves).expect("canon shared");
        for data in [&v_data, &d_data, &la_data, &mx_data] {
            assert_eq!(
                std::fs::canonicalize(data.join("7952987A").join("saves")).expect("canon junction"),
                canon_shared
            );
        }

        // Updating a save via Darner is immediately visible in VODKA, larp-amd, and MiniXS.
        std::fs::write(d_data.join("7952987A").join("saves").join("slot0.bin"), b"from-darner")
            .expect("write save via darner");
        for data in [&v_data, &la_data, &mx_data] {
            assert_eq!(
                std::fs::read(data.join("7952987A").join("saves").join("slot0.bin")).expect("read"),
                b"from-darner"
            );
        }

        // settings.ini written inside each port stays isolated per port.
        std::fs::write(d_data.join("7952987A").join("settings.ini"), "darner=1").expect("d ini");
        std::fs::write(mx_data.join("7952987A").join("settings.ini"), "minixs=1").expect("mx ini");
        assert!(!v_data.join("7952987A").join("settings.ini").exists());
        assert!(!la_data.join("7952987A").join("settings.ini").exists());
        assert_eq!(
            std::fs::read_to_string(d_data.join("7952987A").join("settings.ini")).expect("d read"),
            "darner=1"
        );
        assert_eq!(
            std::fs::read_to_string(mx_data.join("7952987A").join("settings.ini")).expect("mx read"),
            "minixs=1"
        );
    }

    #[test]
    fn seamless_five_runner_switching_backs_up_every_transition_shares_saves_and_isolates_ini() {
        let tmp = tempfile::tempdir().expect("temp");
        let (game_dir, _) = fixture_game(tmp.path());
        let shared = tmp.path().join("larp").join("data");
        let shared_saves = shared.join("7952987A").join("saves");
        std::fs::create_dir_all(&shared_saves).expect("shared saves");
        std::fs::write(shared_saves.join("save.bin"), b"step-0-larp").expect("seed save");
        let backups = tmp.path().join("backups");

        let vodka_home = tmp.path().join("vodka");
        std::fs::create_dir_all(vodka_home.join("D3D12")).expect("vodka d3d12");
        std::fs::write(vodka_home.join("vodka.exe"), b"MZ").expect("vodka");
        std::fs::write(vodka_home.join("D3D12").join("D3D12Core.dll"), b"MZ").expect("dll");
        crate::vodka_release::write_marker(
            &vodka_home,
            &crate::vodka_release::VodkaInstalled {
                tag: "v0.7.0".into(),
                sha256: "a".repeat(64),
                installed_at: 1_800_000_000,
            },
        )
        .expect("vodka marker");

        let darner_home = setup_port(tmp.path(), PortId::Darner, false);
        let larp_amd_home = setup_port(tmp.path(), PortId::LarpAmd, true);
        let minixs_home = setup_port(tmp.path(), PortId::MiniXs, true);

        let mut settings = Settings {
            game_dir: Some(game_dir),
            vodka_home: Some(vodka_home.clone()),
            darner_home: Some(darner_home.clone()),
            larp_amd_home: Some(larp_amd_home.clone()),
            minixs_home: Some(minixs_home.clone()),
            ..Default::default()
        };

        let vodka_spec = crate::launch::vodka::spec_with_shared(
            &settings,
            &vodka_home,
            Some(&shared),
            &backups,
            "20261212-160000",
            &crate::launch::vodka::Inherited::default(),
        )
        .expect("vodka");
        let darner_spec = spec_with_shared(
            PortId::Darner,
            &settings,
            &darner_home,
            Some(&shared),
            &backups,
            "20261212-160000",
            &Inherited::default(),
        )
        .expect("darner");
        let larp_amd_spec = spec_with_shared(
            PortId::LarpAmd,
            &settings,
            &larp_amd_home,
            Some(&shared),
            &backups,
            "20261212-160000",
            &Inherited::default(),
        )
        .expect("larp-amd");
        let minixs_spec = spec_with_shared(
            PortId::MiniXs,
            &settings,
            &minixs_home,
            Some(&shared),
            &backups,
            "20261212-160000",
            &Inherited::default(),
        )
        .expect("minixs");

        let v_data = PathBuf::from(find_env(&vodka_spec, "LARP_DATA_DIR").expect("vodka data"));
        let d_data = PathBuf::from(find_env(&darner_spec, "DARNER_DATA_DIR").expect("darner data"));
        let la_data =
            PathBuf::from(find_env(&larp_amd_spec, "LARP_DATA_DIR").expect("larp-amd data"));
        let mx_data = PathBuf::from(find_env(&minixs_spec, "LARP_DATA_DIR").expect("minixs data"));

        // Walk larp -> VODKA -> Darner -> larp-amd -> MiniXS -> larp with distinct stamps
        let sequence = [
            ("larp v1.3.1 AMD package", &shared, b"from-larp-1".as_slice(), "20261212-160001"),
            (
                &crate::vodka_release::identity(&vodka_home),
                &v_data,
                b"from-vodka".as_slice(),
                "20261212-160002",
            ),
            (
                &crate::port_release::identity(ports::spec(PortId::Darner).release, &darner_home),
                &d_data,
                b"from-darner".as_slice(),
                "20261212-160003",
            ),
            (
                &crate::port_release::identity(ports::spec(PortId::LarpAmd).release, &larp_amd_home),
                &la_data,
                b"from-larp-amd".as_slice(),
                "20261212-160004",
            ),
            (
                &crate::port_release::identity(ports::spec(PortId::MiniXs).release, &minixs_home),
                &mx_data,
                b"from-minixs".as_slice(),
                "20261212-160005",
            ),
            ("larp v1.3.1 AMD package", &shared, b"from-larp-2".as_slice(), "20261212-160006"),
        ];

        let mut backup_count = 0usize;
        for (idx, (runner_id, active_data, payload, stamp)) in sequence.iter().enumerate() {
            let prep = crate::saves::prepare_launch_in(
                &settings,
                runner_id,
                Some(&shared),
                &backups,
                stamp,
            )
            .expect("prepare");
            if idx == 0 {
                assert_eq!(prep, crate::saves::Prep::None);
            } else {
                assert!(matches!(prep, crate::saves::Prep::BackedUp(Some(_))));
                backup_count += 1;
            }
            settings.last_runner = Some((*runner_id).to_string());
            std::fs::write(active_data.join("7952987A").join("saves").join("save.bin"), payload)
                .expect("write save");
            // Immediately visible in larp + all 4 ports!
            for dir in [&shared, &v_data, &d_data, &la_data, &mx_data] {
                assert_eq!(
                    std::fs::read(dir.join("7952987A").join("saves").join("save.bin")).expect("read"),
                    *payload
                );
            }
            std::fs::write(
                active_data.join("7952987A").join("settings.ini"),
                format!("owner={runner_id}"),
            )
            .expect("write ini");
        }
        assert_eq!(backup_count, 5);
        assert_eq!(std::fs::read_dir(&backups).expect("backups dir").count(), 5);
        assert!(
            std::fs::read_to_string(v_data.join("7952987A").join("settings.ini"))
                .expect("v ini")
                .contains("vodka")
        );
        assert!(
            std::fs::read_to_string(d_data.join("7952987A").join("settings.ini"))
                .expect("d ini")
                .contains("darner")
        );
        assert!(
            std::fs::read_to_string(la_data.join("7952987A").join("settings.ini"))
                .expect("la ini")
                .contains("larp-amd")
        );
        assert!(
            std::fs::read_to_string(mx_data.join("7952987A").join("settings.ini"))
                .expect("mx ini")
                .contains("minixs")
        );
    }
}
