//! The larp launch: `larp.exe run <game> --execute` from larp.exe's own
//! folder, its environment, and the preflight lines in front of the Launch
//! button. (Other emulators get their own module beside this one.)

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use super::LaunchSpec;
use crate::gpu::AdapterInfo;
use crate::larp_release::{Flavor, package_root, read_installed};
use crate::larp_update::{RUNTIME_HINT, copy_missing_runtime, package_bin};
use crate::settings::larp_ini::{LarpIni, larp_data_dir_for_settings, larp_settings_path_in};
use crate::settings::{LarpTextures, Settings};

/// What the larp preflight and launch say when no `larp.exe` is found.
const LARP_MISSING: &str =
    "larp.exe not found — put it in Documents\\emu-launcher\\larp\\bin, or pick it with Browse…";

/// The replacement-shader folders larp itself looks in, in its order:
/// `<exe dir>\shader-replace`, then `<exe dir>\..\..\shader-replace`.
fn larp_own_shader_folders(dir: &Path) -> Vec<PathBuf> {
    let mut folders = vec![dir.join("shader-replace")];
    if let Some(root) = dir.parent().and_then(Path::parent) {
        folders.push(root.join("shader-replace"));
    }
    folders
}

/// Where larp's build writes the compiled replacement shaders — a place
/// larp does not look in: `<exe dir>\..\shader-replace`.
fn larp_build_shader_folder(dir: &Path) -> Option<PathBuf> {
    dir.parent().map(|parent| parent.join("shader-replace"))
}

/// The `LARP_SHADER_REPLACE` a launch must add for larp to find its
/// shaders: the build's `<exe dir>\..\shader-replace`, when that folder is
/// there and larp would not find shaders by itself. `None` when the
/// launcher's own `LARP_SHADER_REPLACE` (`inherited`) is set and not empty,
/// or when one of larp's own two folders exists (it finds those itself), or
/// when there is no build folder either.
pub fn larp_shader_replace(larp_exe: &Path, inherited: Option<&OsStr>) -> Option<PathBuf> {
    if inherited.is_some_and(|value| !value.is_empty()) {
        return None;
    }
    let dir = larp_exe.parent()?;
    if larp_own_shader_folders(dir)
        .iter()
        .any(|folder| folder.is_dir())
    {
        return None;
    }
    larp_build_shader_folder(dir).filter(|folder| folder.is_dir())
}

/// The loader DLL larp loads from the folder `LARP_FSR_PATH` names
/// (`larp-gpu`'s `ffx.rs`); the effect libraries beside it (upscaler, frame
/// generation) are loaded by the loader itself.
const FSR_LOADER: &str = "amd_fidelityfx_loader_dx12.dll";

/// The user's own value of a path variable as larp reads it for FSR: set and
/// not blank (`std::env::var`, so a value that is not Unicode counts as unset).
fn user_fsr_path(inherited: Option<&OsStr>) -> Option<&str> {
    inherited
        .and_then(OsStr::to_str)
        .filter(|value| !value.trim().is_empty())
}

/// The `LARP_FSR_PATH` a launch adds for larp to find AMD's FidelityFX
/// runtime: `<larp dir>\fsr`, when that folder holds the loader DLL larp
/// needs ([`FSR_LOADER`]) and the launcher's own `LARP_FSR_PATH`
/// (`inherited`) is unset or blank. `None` otherwise: larp then uses the
/// user's value, or has no FSR and leaves the game's own upscaler.
pub fn larp_fsr_path(larp_exe: &Path, inherited: Option<&OsStr>) -> Option<PathBuf> {
    if user_fsr_path(inherited).is_some() {
        return None;
    }
    let folder = larp_exe.parent()?.join("fsr");
    folder.join(FSR_LOADER).is_file().then_some(folder)
}

/// The wave size a larp launch asks for by default.
const LARP_HOST_MAX_WAVE_DEFAULT: &str = "32";

/// The `LARP_HOST_MAX_WAVE` a launch adds: `32`, larp issue #39 (folded
/// mouths on AMD cards), the AMD build's faces fix. Only larp's AMD build
/// reads it at run time (it accepts the value within the card's wave range,
/// so it only changes AMD cards that report up to 64, where it fixes the
/// faces); the standard (NVIDIA) and Intel Arc builds ignore it and read the
/// card's wave size themselves, and their shader-cache key uses the wave size
/// they really run with, so leaving it out changes nothing in the game and
/// rebuilds no shaders. So it is added for the AMD build and when `build` (the
/// installed package's, [`installed_build`]) is not known (a source build, no
/// BUILD.txt or marker), and not for the standard or Intel Arc build. The AMD build's
/// shader-cache key changes with it, so the first start after the launcher
/// began passing it recompiles the shaders once. `None` also when the
/// launcher's own `LARP_HOST_MAX_WAVE` (`inherited_max_wave`) or
/// `LARP_HOST_WAVE` (`inherited_wave`) is set and not empty: the user's
/// choice stays.
pub fn larp_host_max_wave(
    inherited_max_wave: Option<&OsStr>,
    inherited_wave: Option<&OsStr>,
    build: Option<Flavor>,
) -> Option<(String, String)> {
    let set = |value: Option<&OsStr>| value.is_some_and(|value| !value.is_empty());
    if matches!(build, Some(Flavor::Standard | Flavor::Arc))
        || set(inherited_max_wave)
        || set(inherited_wave)
    {
        return None;
    }
    Some((
        "LARP_HOST_MAX_WAVE".to_string(),
        LARP_HOST_MAX_WAVE_DEFAULT.to_string(),
    ))
}

/// The build of the package `larp_exe` belongs to (its launcher marker, else
/// its BUILD.txt, [`read_installed`]). `None` for a source build, any other
/// larp.exe, or a package that says nothing.
fn installed_build(larp_exe: Option<&Path>) -> Option<Flavor> {
    let root = package_root(larp_exe?)?;
    read_installed(&root).map(|installed| installed.build)
}

/// larp's own settings file as it is now, when there is one.
fn larp_file_ini(settings: &Settings, data_dir: Option<&Path>) -> Option<LarpIni> {
    let game = settings.resolved_game_exe()?;
    let path = larp_settings_path_in(&game, data_dir?)?;
    Some(LarpIni::parse(&std::fs::read_to_string(path).ok()?))
}

/// The texture choice larp's own settings file holds: its `texture_detail`
/// (one or two levels down is [`LarpTextures::Optimized`]). `None` while
/// there is no file, or when the value is not one larp lists.
fn larp_file_textures(settings: &Settings, data_dir: Option<&Path>) -> Option<LarpTextures> {
    let game = settings.resolved_game_exe()?;
    let path = larp_settings_path_in(&game, data_dir?)?;
    let ini = LarpIni::parse(&std::fs::read_to_string(path).ok()?);
    LarpTextures::from_ini(ini.get("texture_detail")?)
}

/// The larp launch: `larp.exe run <game> --execute` from larp.exe's own
/// folder, followed by the profile argument ([`crate::settings::LarpOptions::to_args`]).
/// Never a `--stream-budget`, not even with optimized textures: those are
/// only `texture_detail` in larp's settings.ini, and larp's own automatic
/// budget sizes the streaming pool. larp
/// finds its files from its own exe path and is configured through the
/// user's own `LARP_*` environment, which is inherited untouched, and its own
/// `settings.ini`). The textures choice is the file's `texture_detail` when
/// the file exists (the launcher's own saved value until then). Added to
/// the environment, in this order: `LARP_SHADER_REPLACE` pointing at the
/// build's shader folder, only when larp would not find shaders itself and
/// the user has not set it ([`larp_shader_replace`]); `LARP_FSR_PATH` at the
/// `fsr` folder beside larp.exe, only when it holds the FidelityFX loader
/// and the user has not set it ([`larp_fsr_path`]); `LARP_HOST_MAX_WAVE=32`,
/// the AMD build's face fix (larp issue #39), not with the standard (NVIDIA)
/// build and not when the user has set `LARP_HOST_MAX_WAVE` or
/// `LARP_HOST_WAVE` ([`larp_host_max_wave`]); then
/// what settings.ini has no key for: the display mode, and `LARP_LOG=warn`
/// ([`crate::settings::LarpOptions::to_env`]). The frame rate, upscaler,
/// frame generation, Reflex and texture detail are not passed: larp reads
/// them from its settings file, and its F10 menu stays free to change them.
pub fn spec(settings: &Settings) -> anyhow::Result<LaunchSpec> {
    let made = build_spec(settings)?;
    ensure_package_dirs(&made.program);
    ensure_data_dir(&made.env);
    Ok(made)
}

/// [`spec`] without touching the disk: the command a launch would run, with
/// none of the folders it needs made.
pub fn build_spec(settings: &Settings) -> anyhow::Result<LaunchSpec> {
    spec_in(settings, larp_data_dir_for_settings(settings).as_deref())
}

/// The data folder a launch passes is made before larp starts (the shared
/// save folder may not exist yet on a machine larp never ran on).
fn ensure_data_dir(env: &[(String, String)]) {
    if let Some((_, dir)) = env.iter().rev().find(|(key, _)| key == "LARP_DATA_DIR") {
        let _ = std::fs::create_dir_all(dir);
    }
}

/// A package install keeps larp's cache and logs in its root (its saves are
/// in the shared folder): makes those folders (before a launch needs them).
/// Nothing for a source build.
fn ensure_package_dirs(exe: &Path) {
    if let Some(root) = package_root(exe) {
        for name in ["cache", "logs"] {
            let _ = std::fs::create_dir_all(root.join(name));
        }
    }
}

/// [`spec`] with larp's data folder given (`None`: no settings file).
fn spec_in(settings: &Settings, data_dir: Option<&Path>) -> anyhow::Result<LaunchSpec> {
    let mut settings = settings.clone();
    if let Some(textures) = larp_file_textures(&settings, data_dir) {
        settings.larp.textures = textures;
    }
    let ini = larp_file_ini(&settings, data_dir);
    let shader = std::env::var_os("LARP_SHADER_REPLACE");
    let fsr = std::env::var_os("LARP_FSR_PATH");
    let max_wave = std::env::var_os("LARP_HOST_MAX_WAVE");
    let wave = std::env::var_os("LARP_HOST_WAVE");
    let dlss = std::env::var_os("LARP_DLSS_PATH");
    let cache_dir = std::env::var_os("LARP_CACHE_DIR");
    let data_dir = std::env::var_os("LARP_DATA_DIR");
    let build = installed_build(settings.resolved_larp_exe().as_deref());
    spec_full(
        &settings,
        &Inherited {
            shader: shader.as_deref(),
            fsr: fsr.as_deref(),
            max_wave: max_wave.as_deref(),
            wave: wave.as_deref(),
            dlss: dlss.as_deref(),
            cache_dir: cache_dir.as_deref(),
            data_dir: data_dir.as_deref(),
            ini: ini.as_ref(),
            build,
        },
    )
}

/// [`spec`] with the launcher's own `LARP_SHADER_REPLACE`,
/// `LARP_FSR_PATH`, `LARP_HOST_MAX_WAVE` and `LARP_HOST_WAVE` given. (These
/// older tests are about the other variables: they let the user's own
/// `LARP_DATA_DIR` be set, so the shared save folder is not in their lists.)
#[cfg(test)]
fn spec_with(
    settings: &Settings,
    inherited_shader: Option<&OsStr>,
    inherited_fsr: Option<&OsStr>,
    inherited_max_wave: Option<&OsStr>,
    inherited_wave: Option<&OsStr>,
) -> anyhow::Result<LaunchSpec> {
    spec_full(
        settings,
        &Inherited {
            shader: inherited_shader,
            fsr: inherited_fsr,
            max_wave: inherited_max_wave,
            wave: inherited_wave,
            data_dir: Some(OsStr::new("the-users-own-data-dir")),
            ..Default::default()
        },
    )
}

/// The launcher's own values of the variables a launch may add; a set and
/// not blank one is the user's choice and is left alone.
#[derive(Default)]
struct Inherited<'a> {
    shader: Option<&'a OsStr>,
    fsr: Option<&'a OsStr>,
    max_wave: Option<&'a OsStr>,
    wave: Option<&'a OsStr>,
    dlss: Option<&'a OsStr>,
    cache_dir: Option<&'a OsStr>,
    data_dir: Option<&'a OsStr>,
    /// larp's settings.ini as read, for the variables its options name (they
    /// are not flags: see [`crate::larp_flags::owner_of`]).
    ini: Option<&'a LarpIni>,
    /// The build of the installed package ([`installed_build`]); `None` when
    /// it is not known (the AMD face fix is then passed).
    build: Option<Flavor>,
}

fn is_set(value: Option<&OsStr>) -> bool {
    value.is_some_and(|value| !value.is_empty())
}

/// The `LARP_DLSS_PATH` a launch adds: `<larp dir>\dlss`, when that folder
/// holds `nvngx_dlss.dll` and the launcher's own `LARP_DLSS_PATH` is unset or
/// blank.
pub fn larp_dlss_path(larp_exe: &Path, inherited: Option<&OsStr>) -> Option<PathBuf> {
    if user_fsr_path(inherited).is_some() {
        return None;
    }
    let folder = larp_exe.parent()?.join("dlss");
    folder.join("nvngx_dlss.dll").is_file().then_some(folder)
}

/// [`spec_with`] with every inherited variable given.
fn spec_full(settings: &Settings, inherited: &Inherited<'_>) -> anyhow::Result<LaunchSpec> {
    let program = settings
        .resolved_larp_exe()
        .ok_or_else(|| anyhow::anyhow!(LARP_MISSING))?;
    let game = settings
        .resolved_game_exe()
        .ok_or_else(|| anyhow::anyhow!("No game executable selected."))?;
    // A package install runs from its root (as larp's own launch.ps1 does); a
    // source build from larp.exe's folder.
    let package = package_root(&program);
    let cwd = package.clone().unwrap_or_else(|| {
        program
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    });
    let mut env = auto_env(settings, Some(&program), inherited);
    // The user's own flags (Settings -> Flags) have the last word: "off"
    // ones are not passed at all (not even from the launcher's environment),
    // the others replace whatever was computed.
    let env_remove = apply_user_flags(&mut env, settings, inherited.ini);
    let mut args = vec![
        "run".to_string(),
        game.display().to_string(),
        "--execute".to_string(),
    ];
    args.extend(settings.larp.to_args());
    Ok(LaunchSpec {
        program,
        args,
        cwd,
        env,
        env_remove,
        log_header: vec![crate::larp_flags::flags_line(settings, inherited.ini)],
    })
}

/// The environment a launch adds on its own, before the user's flags: the
/// shader folder when larp would not find it (first), the FidelityFX and
/// DLSS folders beside larp.exe when they are there, a package install's
/// cache folder, the shared save folder (always, unless the user's own
/// environment sets `LARP_DATA_DIR`), the AMD build's face fix unless the
/// package is the standard build or the user chose a wave size, then the
/// launcher's own options (display mode, quiet logs) and the 120 or 240 frame
/// rate cap when one is chosen.
/// The folders beside larp.exe need `program` (larp.exe); without one there
/// are none.
fn auto_env(
    settings: &Settings,
    program: Option<&Path>,
    inherited: &Inherited<'_>,
) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = Vec::new();
    if let Some(program) = program {
        let package = package_root(program);
        if let Some(folder) = larp_shader_replace(program, inherited.shader) {
            env.push((
                "LARP_SHADER_REPLACE".to_string(),
                folder.display().to_string(),
            ));
        }
        if let Some(folder) = larp_fsr_path(program, inherited.fsr) {
            env.push(("LARP_FSR_PATH".to_string(), folder.display().to_string()));
        }
        if let Some(folder) = larp_dlss_path(program, inherited.dlss) {
            env.push(("LARP_DLSS_PATH".to_string(), folder.display().to_string()));
        }
        // Caches are per runner: a package install keeps its own.
        if let Some(root) = &package
            && !is_set(inherited.cache_dir)
        {
            env.push((
                "LARP_CACHE_DIR".to_string(),
                root.join("cache").display().to_string(),
            ));
        }
    }
    // Saves are shared: every larp build and translation layer is pointed at
    // larp's standard data folder, so switching keeps the same progress.
    if !is_set(inherited.data_dir)
        && let Some(shared) = crate::settings::shared_saves_dir()
    {
        env.push(("LARP_DATA_DIR".to_string(), shared.display().to_string()));
    }
    env.extend(larp_host_max_wave(
        inherited.max_wave,
        inherited.wave,
        inherited.build,
    ));
    env.extend(settings.larp.to_env());
    // A 120 or 240 cap is not a settings.ini value: it is passed here, after
    // the launcher's own options and before the user's flags are applied.
    // (`LARP_FRAME_RATE` is the FPS cap row's, so a stored flag of that name
    // is never applied and cannot replace it: see `owner_of`.)
    if let Some(rate) = settings.frame_rate_high() {
        env.push(("LARP_FRAME_RATE".to_string(), rate.to_string()));
    }
    env
}

/// What the launcher would pass on its own right now (the user's flags not
/// applied), for the Flags page: the real environment, the settings' larp.exe.
/// ("Applied" below: names that are another setting are left out of the
/// user's flags, and the log names only the applied ones.)
pub fn automatic_env(settings: &Settings) -> Vec<(String, String)> {
    let var = |name: &str| std::env::var_os(name);
    let (shader, fsr, max_wave, wave, dlss, cache_dir, data_dir) = (
        var("LARP_SHADER_REPLACE"),
        var("LARP_FSR_PATH"),
        var("LARP_HOST_MAX_WAVE"),
        var("LARP_HOST_WAVE"),
        var("LARP_DLSS_PATH"),
        var("LARP_CACHE_DIR"),
        var("LARP_DATA_DIR"),
    );
    let program = settings.resolved_larp_exe();
    auto_env(
        settings,
        program.as_deref(),
        &Inherited {
            shader: shader.as_deref(),
            fsr: fsr.as_deref(),
            max_wave: max_wave.as_deref(),
            wave: wave.as_deref(),
            dlss: dlss.as_deref(),
            cache_dir: cache_dir.as_deref(),
            data_dir: data_dir.as_deref(),
            ini: None,
            build: installed_build(program.as_deref()),
        },
    )
}

/// Applies the user's flags to a computed environment: every flag that is
/// off is taken out of it (and named in the returned list, so an inherited
/// value is removed from the child too), every value replaces any automatic
/// one. A flag that is both off and valued is off. Names that are not
/// `LARP_*` names and empty values are ignored. With no flags nothing
/// changes.
fn apply_user_flags(
    env: &mut Vec<(String, String)>,
    settings: &Settings,
    ini: Option<&LarpIni>,
) -> Vec<String> {
    // A name that is really another setting (a settings.ini option's variable,
    // the Launch tab's display mode and log level) is never applied here: it
    // would lock that setting behind the user's back.
    let applied = |name: &str| {
        crate::larp_flags::valid_name(name) && crate::larp_flags::owner_of(name, ini).is_none()
    };
    let mut remove = Vec::new();
    for name in &settings.larp_flags_off {
        if !applied(name) {
            continue;
        }
        env.retain(|(key, _)| key != name);
        remove.push(name.clone());
    }
    for (name, value) in &settings.larp_flags {
        let value = value.trim();
        if !applied(name) || value.is_empty() || settings.larp_flags_off.contains(name) {
            continue;
        }
        env.retain(|(key, _)| key != name);
        env.push((name.clone(), value.to_string()));
    }
    remove
}

/// The "Game files" preflight line: larp mounts the game exe's folder as the
/// game drive, so `MicrosoftGame.config` (any case: the real one is
/// `MicrosoftGame.Config`) must be a file in that folder. A lone copied exe
/// cannot run.
fn larp_game_files_line(game: &Path) -> (bool, String) {
    let dir = game.parent().unwrap_or(Path::new("."));
    let found = std::fs::read_dir(dir)
        .map(|entries| {
            entries.filter_map(|entry| entry.ok()).any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .eq_ignore_ascii_case("MicrosoftGame.config")
                    && entry.file_type().is_ok_and(|kind| kind.is_file())
            })
        })
        .unwrap_or(false);
    if found {
        (true, format!("Game files {}", dir.display()))
    } else {
        (
            false,
            format!(
                "larp needs the game's files next to the exe: no MicrosoftGame.config in {} — pick the exe inside the game's folder, or click Auto",
                dir.display()
            ),
        )
    }
}

/// The preflight lines for a found `larp.exe`: the file itself, its D3D12
/// runtime (the Agility SDK its `D3D12SDKPath` export points at) and its
/// replacement shaders.
fn larp_preflight_lines(exe: &Path, inherited: Option<&OsStr>) -> Vec<(bool, String)> {
    let dir = exe.parent().unwrap_or(Path::new("."));
    let mut lines = vec![(true, format!("larp.exe {}", built_age(exe)))];
    let runtime = dir.join("D3D12");
    lines.push(if runtime.join("D3D12Core.dll").is_file() {
        (true, format!("D3D12 runtime {}", runtime.display()))
    } else {
        (
            false,
            format!(
                "larp's D3D12 runtime is missing: put D3D12Core.dll and d3d12SDKLayers.dll (Agility SDK 1.620) in {}",
                runtime.display()
            ),
        )
    });
    lines.push(larp_shader_line(exe, inherited));
    lines
}

/// The FSR preflight line. It never blocks a launch (it always holds):
/// without the FidelityFX runtime larp keeps the game's own upscaler.
fn larp_fsr_line(exe: &Path, inherited: Option<&OsStr>) -> (bool, String) {
    let folder = match user_fsr_path(inherited) {
        // The user's own folder, as larp trims it, when it holds the loader.
        Some(user) => {
            let folder = PathBuf::from(user.trim_end_matches(['\\', '/']));
            folder
                .join(FSR_LOADER)
                .is_file()
                .then(|| format!("{} (LARP_FSR_PATH)", folder.display()))
        }
        None => larp_fsr_path(exe, None).map(|folder| folder.display().to_string()),
    };
    match folder {
        Some(folder) => (true, format!("FSR {folder}")),
        None => (
            true,
            "FSR not found — larp uses the game's own upscaler".to_string(),
        ),
    }
}

/// The SDL3 preflight line. It never blocks a launch (it always holds):
/// without `SDL3.dll` larp reads pads through XInput, which sees no
/// DualSense or DualShock 4. larp looks in the folder `LARP_SDL_PATH` names
/// when that is set, else beside larp.exe (`gameinput/sdl.rs`), so only that
/// place counts.
fn larp_sdl_line(exe: &Path, inherited: Option<&OsStr>) -> (bool, String) {
    let folder = match inherited.filter(|value| !value.is_empty()) {
        Some(user) => PathBuf::from(user),
        None => exe.parent().unwrap_or(Path::new(".")).to_path_buf(),
    };
    let dll = folder.join("SDL3.dll");
    if dll.is_file() {
        (true, format!("SDL3 {}", dll.display()))
    } else {
        (
            true,
            "SDL3.dll not found — DualSense/DS4 via SDL off".to_string(),
        )
    }
}

/// The two optional-runtime preflight lines of a found `larp.exe` (FSR,
/// SDL3), each holding whatever it finds.
fn larp_optional_lines(
    exe: &Path,
    inherited_fsr: Option<&OsStr>,
    inherited_sdl: Option<&OsStr>,
) -> Vec<(bool, String)> {
    vec![
        larp_fsr_line(exe, inherited_fsr),
        larp_sdl_line(exe, inherited_sdl),
    ]
}

/// The replacement-shaders preflight line: it holds when larp will find a
/// folder — the user's own `LARP_SHADER_REPLACE`, one of larp's own two
/// folders, or the build's (which the launch passes along).
fn larp_shader_line(exe: &Path, inherited: Option<&OsStr>) -> (bool, String) {
    if let Some(value) = inherited.filter(|value| !value.is_empty()) {
        return (
            true,
            format!(
                "Replacement shaders {} (LARP_SHADER_REPLACE)",
                value.to_string_lossy()
            ),
        );
    }
    let dir = exe.parent().unwrap_or(Path::new("."));
    let own = larp_own_shader_folders(dir);
    if let Some(found) = own
        .iter()
        .find(|folder| folder.is_dir())
        .cloned()
        .or_else(|| larp_shader_replace(exe, inherited))
    {
        return (true, format!("Replacement shaders {}", found.display()));
    }
    let looked: Vec<String> = own
        .iter()
        .cloned()
        .chain(larp_build_shader_folder(dir))
        .map(|folder| folder.display().to_string())
        .collect();
    (
        false,
        format!(
            "No replacement shaders: none of these folders exists: {} (build larp, or set LARP_SHADER_REPLACE)",
            looked.join(", ")
        ),
    )
}

/// What stands between the launcher and the Launch button.
pub struct Preflight {
    pub ok: bool,
    /// One line per check: (holds, text).
    pub lines: Vec<(bool, String)>,
}

/// Cheap preflight over the settings — no spawning, `is_file` only.
pub fn preflight(settings: &Settings, adapters: &[AdapterInfo]) -> Preflight {
    let mut lines = Vec::new();
    match settings.resolved_game_exe() {
        Some(game) => lines.push((true, format!("Game {}", truncate_path(&game)))),
        None if settings.game_dir.is_some() => lines.push((
            false,
            format!(
                "No game executable found in {}.",
                settings
                    .game_dir
                    .as_ref()
                    .map(|d| d.display().to_string())
                    .unwrap_or_default()
            ),
        )),
        None => lines.push((
            false,
            "No game folder selected — pick one with Browse Folder.".into(),
        )),
    }
    // Without a game exe the line above already says so.
    if let Some(game) = settings.resolved_game_exe() {
        lines.push(larp_game_files_line(&game));
    }
    match settings.resolved_larp_exe() {
        Some(exe) => {
            lines.extend(larp_preflight_lines(
                &exe,
                std::env::var_os("LARP_SHADER_REPLACE").as_deref(),
            ));
            if runtime_hint_needed(settings, &exe) {
                lines.push((false, RUNTIME_HINT.to_string()));
            }
            // FSR and SDL3 are optional: their lines always hold.
            lines.extend(larp_optional_lines(
                &exe,
                std::env::var_os("LARP_FSR_PATH").as_deref(),
                std::env::var_os("LARP_SDL_PATH").as_deref(),
            ));
        }
        None => lines.push((
            false,
            match crate::larp_location::classify(settings) {
                crate::larp_location::Kind::Missing { old } => {
                    format!("{} — see Setup", crate::larp_location::moved_message(&old))
                }
                _ => LARP_MISSING.into(),
            },
        )),
    }
    for issue in settings.validate(adapters) {
        if matches!(issue.severity, crate::settings::Severity::Block) {
            lines.push((false, issue.message));
        }
    }
    Preflight {
        ok: lines.iter().all(|(holds, _)| *holds),
        lines,
    }
}

/// Whether a source build lacks the D3D12 runtime and there is no installed
/// package to borrow it from (the check line then says to install larp once).
fn runtime_hint_needed(settings: &Settings, exe: &Path) -> bool {
    package_root(exe).is_none()
        && !exe
            .parent()
            .is_some_and(|dir| dir.join("D3D12").join("D3D12Core.dll").is_file())
        && package_bin(&settings.larp_install_root()).is_none()
}

/// A source build's larp.exe lacking D3D12, FSR or DLSS gets them from the
/// installed package's `bin` (only what is missing, never over a file that is
/// there). Returns the files copied; nothing for a package install, for a
/// larp.exe that is the package's own, or when no package is installed.
pub fn borrow_runtime(settings: &Settings) -> Vec<String> {
    match borrow_plan(settings) {
        Some((bin, release_dir)) => copy_missing_runtime(&bin, &release_dir).unwrap_or_default(),
        None => Vec::new(),
    }
}

/// Where [`borrow_runtime`] would copy from and to (the package's `bin` and
/// the source build's folder), when it applies: cheap, so the window can ask
/// and then do the copying (it can be 200 MB) on a thread.
pub fn borrow_plan(settings: &Settings) -> Option<(PathBuf, PathBuf)> {
    let exe = settings.resolved_larp_exe()?;
    if package_root(&exe).is_some() {
        return None;
    }
    let bin = package_bin(&settings.larp_install_root())?;
    let release_dir = exe.parent()?.to_path_buf();
    (release_dir != bin).then_some((bin, release_dir))
}

/// A path shortened for one line.
fn truncate_path(path: &Path) -> String {
    crate::settings::truncate_middle(&path.display().to_string(), 52)
}

/// How long ago a file was built, for the preflight line.
fn built_age(path: &Path) -> String {
    let age = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok());
    let Some(age) = age else { return String::new() };
    let secs = age.as_secs();
    if secs < 90 {
        "built just now".into()
    } else if secs < 90 * 60 {
        format!("built {} min ago", secs / 60)
    } else if secs < 36 * 3600 {
        format!("built {} h ago", secs / 3600)
    } else {
        format!("built {} d ago", secs / 86_400)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::{Streams, build_command};
    use crate::settings::{
        LarpDisplay, LarpFpsCap, LarpFrameGen, LarpOptions, LarpProfile, LarpReflex, LarpUpscaler,
        LarpUpscalerQuality,
    };
    use std::fs::File;

    /// A fake `larp.exe` and a fake game in one temp tree, for the larp tests.
    fn larp_fixture() -> (tempfile::TempDir, Settings) {
        let dir = tempfile::tempdir().expect("a temp dir");
        std::fs::write(dir.path().join("larp.exe"), b"MZ").expect("a fake larp");
        std::fs::write(dir.path().join("game_scarlett_master.exe"), b"MZ").expect("a fake game");
        let settings = Settings {
            larp_exe: Some(dir.path().join("larp.exe")),
            game_dir: Some(dir.path().to_path_buf()),
            ..Default::default()
        };
        (dir, settings)
    }

    /// The `LARP_*` environment a default larp launch asks for: the AMD
    /// face fix, then the display mode (the fixtures have no shader or FSR
    /// folder to point at).
    /// The shared save folder as a launch passes it.
    fn shared_data() -> (String, String) {
        (
            "LARP_DATA_DIR".to_string(),
            crate::settings::shared_saves_dir()
                .expect("a shared folder")
                .display()
                .to_string(),
        )
    }

    /// [`default_larp_env`] for a launch that is not told the user's own
    /// data folder: the shared save folder comes first.
    fn default_env_with_saves() -> Vec<(String, String)> {
        let mut env = vec![shared_data()];
        env.extend(default_larp_env());
        env
    }

    fn default_larp_env() -> Vec<(String, String)> {
        vec![
            ("LARP_HOST_MAX_WAVE".to_string(), "32".to_string()),
            ("LARP_DISPLAY_MODE".to_string(), "borderless".to_string()),
        ]
    }

    /// The larp launch is `larp.exe run <game> --execute` from larp.exe's
    /// folder, with only larp's own start-up options in the environment (by
    /// default the display mode).
    #[test]
    fn the_larp_spec_is_run_game_execute_and_nothing_else() {
        let (dir, mut settings) = larp_fixture();
        let larp = dir.path().join("larp.exe");
        let game = dir.path().join("game_scarlett_master.exe");
        let expected_args = [
            "run".to_string(),
            game.display().to_string(),
            "--execute".to_string(),
        ];
        let made = spec(&settings).expect("a larp spec");
        assert_eq!(made.program, larp);
        assert_eq!(made.args, expected_args);
        assert_eq!(made.cwd, dir.path());
        assert_eq!(
            made.env,
            default_env_with_saves(),
            "only the shared saves and larp's display mode are set by default"
        );
        // Display, profile and quiet logs are the launcher's own options:
        // they change the environment or the arguments, nothing else.
        settings.close_on_launch = false;
        settings.larp_repo = Some(dir.path().to_path_buf());
        let made = spec(&settings).expect("a larp spec");
        assert_eq!(made.program, larp);
        assert_eq!(made.args, expected_args);
        assert_eq!(
            made.env,
            default_env_with_saves(),
            "no launcher switch leaks in"
        );
    }

    /// The Memory settings reach larp: the profile as an argument after
    /// `--execute` (the optimized textures add none: no stream budget), quiet
    /// logs as environment after the face fix and the display mode (the
    /// textures' detail level lives in settings.ini).
    #[test]
    fn the_larp_memory_settings_become_arguments_and_environment() {
        let (dir, mut settings) = larp_fixture();
        settings.larp = LarpOptions {
            profile: LarpProfile::SeriesS,
            textures: LarpTextures::Optimized,
            quiet_logs: true,
            ..Default::default()
        };
        let game = dir.path().join("game_scarlett_master.exe");
        let made = spec_with(&settings, None, None, None, None).expect("a larp spec");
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
        let mut expected_env = default_larp_env();
        // Quiet logs only: the texture detail is not environment any more.
        expected_env.push(("LARP_LOG".to_string(), "warn".to_string()));
        assert_eq!(made.env, expected_env);
        // Optimized textures on Series X: no console and no budget either.
        settings.larp.profile = LarpProfile::SeriesX;
        let made = spec_with(&settings, None, None, None, None).expect("a larp spec");
        assert_eq!(made.args.len(), 3);
        // The defaults add nothing: the command stays exactly three arguments.
        settings.larp = LarpOptions::default();
        let made = spec_with(&settings, None, None, None, None).expect("a larp spec");
        assert_eq!(made.args.len(), 3);
        assert_eq!(made.env, default_larp_env());
    }

    /// A settings.ini under a data dir the fixture's game points at (its
    /// `MicrosoftGame.Config` names title 7952987A), with `texture_detail`
    /// set as given.
    fn ini_with_texture_detail(dir: &Path, value: &str) {
        let title = dir.join("7952987A");
        std::fs::create_dir_all(&title).expect("the title folder");
        std::fs::write(
            title.join("settings.ini"),
            format!(
                "[picture]

; Texture detail. Streamed textures coarser.
                 ; Values: default, full, 1 level down, 2 levels down. Takes effect at once. LARP_TEXTURE_DETAIL wins over it.
                 texture_detail = {value}
"
            ),
        )
        .expect("a settings file");
    }

    /// No launch passes a `--stream-budget`, whatever larp's own settings.ini
    /// holds for `texture_detail` (default, full, one or two levels down) and
    /// whatever the launcher's own (migration-source) field says, with and
    /// without the Series S profile: larp's automatic budget decides. The
    /// file's value still reads as Quality (default, full) or Optimized (one
    /// or two levels down). Nothing of the six settings.ini options becomes
    /// environment.
    #[test]
    fn no_stream_budget_is_passed_whatever_the_settings_files_texture_detail() {
        let (dir, mut settings) = larp_fixture();
        std::fs::write(
            dir.path().join("MicrosoftGame.Config"),
            "<Game><TitleId>7952987A</TitleId></Game>",
        )
        .expect("a config");
        let data = tempfile::tempdir().expect("a data dir");
        // Three arguments (run, the game, --execute), plus the console pair
        // with Series S: nothing else, and no budget anywhere.
        let check = |settings: &Settings, what: &str| {
            let made = spec_in(settings, Some(data.path())).expect("a spec");
            let console: &[&str] = match settings.larp.profile {
                LarpProfile::SeriesX => &[],
                LarpProfile::SeriesS => &["--console", "series-s"],
            };
            assert_eq!(
                made.args[3..],
                console.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
                "{what}"
            );
            assert!(
                !made.args.iter().any(|arg| arg == "--stream-budget"),
                "{what}: {:?}",
                made.args
            );
            assert_eq!(
                made.env,
                default_env_with_saves(),
                "{what}: texture detail is not environment"
            );
        };
        for profile in LarpProfile::ALL {
            settings.larp.profile = profile;
            // No file yet: the launcher's own value, either way.
            for textures in LarpTextures::ALL {
                settings.larp.textures = textures;
                check(&settings, &format!("no file, {textures:?}, {profile:?}"));
            }
            // A file: every texture_detail it can hold, with the launcher's
            // own field at either value (stale or back at its default).
            for (value, expected) in [
                ("default", LarpTextures::Quality),
                ("full", LarpTextures::Quality),
                ("1 level down", LarpTextures::Optimized),
                ("2 levels down", LarpTextures::Optimized),
            ] {
                ini_with_texture_detail(data.path(), value);
                assert_eq!(
                    larp_file_textures(&settings, Some(data.path())),
                    Some(expected),
                    "{value}"
                );
                for textures in LarpTextures::ALL {
                    settings.larp.textures = textures;
                    check(&settings, &format!("{value}, {textures:?}, {profile:?}"));
                }
            }
            // Next profile starts with no file again.
            std::fs::remove_file(data.path().join("7952987A").join("settings.ini"))
                .expect("the settings file");
        }
    }

    /// None of the six settings.ini options reach larp as environment, whatever
    /// the launcher's own (migration-source) fields hold.
    #[test]
    fn the_settings_ini_options_are_not_passed_as_environment() {
        let (_dir, mut settings) = larp_fixture();
        settings.larp = LarpOptions {
            fps_cap: LarpFpsCap::Fps60,
            upscaler: LarpUpscaler::Dlss,
            upscaler_quality: LarpUpscalerQuality::Balanced,
            frame_generation: LarpFrameGen::X4,
            reflex: LarpReflex::Boost,
            ..Default::default()
        };
        let made = spec_with(&settings, None, None, None, None).expect("a larp spec");
        assert_eq!(made.env, default_larp_env());
        for key in [
            "LARP_FRAME_RATE",
            "LARP_UPSCALER",
            "LARP_UPSCALER_SCALE",
            "LARP_FRAME_GENERATION",
            "LARP_REFLEX",
            "LARP_TEXTURE_DETAIL",
        ] {
            assert!(made.env.iter().all(|(name, _)| name != key), "{key}");
        }
    }

    /// A 120 or 240 frame rate cap is not a settings.ini value (the file lists
    /// default, 30, 40 and 60): it is passed as `LARP_FRAME_RATE`, after the
    /// launcher's own options. Unset, or a stored value that is neither,
    /// passes nothing.
    #[test]
    fn a_120_or_240_cap_is_passed_as_larp_frame_rate_after_the_launchers_options() {
        let (_dir, mut settings) = larp_fixture();
        let pair = |k: &str, v: &str| (k.to_string(), v.to_string());
        let made = spec_with(&settings, None, None, None, None).expect("a larp spec");
        assert_eq!(made.env, default_larp_env(), "unset: today's environment");
        settings.larp.quiet_logs = true;
        for rate in [120u32, 240] {
            settings.larp_frame_rate_high = Some(rate);
            let made = spec_with(&settings, None, None, None, None).expect("a larp spec");
            let mut expected = default_larp_env();
            expected.push(pair("LARP_LOG", "warn"));
            expected.push(pair("LARP_FRAME_RATE", &rate.to_string()));
            assert_eq!(made.env, expected, "{rate}");
            // The Flags page's "what the launcher passes by itself" has it too.
            assert!(
                automatic_env(&settings).contains(&pair("LARP_FRAME_RATE", &rate.to_string())),
                "{rate}"
            );
        }
        // A value that is neither 120 nor 240 (a hand-edited file) is not passed.
        for odd in [0u32, 77, 1000] {
            settings.larp_frame_rate_high = Some(odd);
            let made = spec_with(&settings, None, None, None, None).expect("a larp spec");
            assert!(
                made.env.iter().all(|(key, _)| key != "LARP_FRAME_RATE"),
                "{odd}"
            );
        }
        // One of larp's own caps in the launcher's (migration-source) field
        // passes nothing either: that one goes to settings.ini.
        settings.larp_frame_rate_high = None;
        settings.larp.fps_cap = LarpFpsCap::Fps60;
        let made = spec_with(&settings, None, None, None, None).expect("a larp spec");
        assert!(made.env.iter().all(|(key, _)| key != "LARP_FRAME_RATE"));
    }

    /// The cap sits before the user's flags, which are applied after it. A
    /// stored flag named `LARP_FRAME_RATE` is the FPS cap row's variable (see
    /// `larp_flags::owner_of`): it is never applied, so it neither replaces nor
    /// strips the launcher's own value.
    #[test]
    fn the_frame_rate_cap_comes_before_the_users_flags_and_a_flag_of_that_name_changes_nothing() {
        let (_dir, mut settings, _root) = flag_settings();
        settings.larp_frame_rate_high = Some(120);
        settings
            .larp_flags
            .insert("LARP_FRAME_RATE".into(), "30".into());
        settings
            .larp_flags
            .insert("LARP_CONTROLS".into(), "pad".into());
        let made = spec_full(&settings, &Inherited::default()).expect("a spec");
        let rates: Vec<&str> = made
            .env
            .iter()
            .filter(|(key, _)| key == "LARP_FRAME_RATE")
            .map(|(_, value)| value.as_str())
            .collect();
        assert_eq!(rates, ["120"], "the launcher's cap, once, not the flag's");
        let at = |name: &str| made.env.iter().position(|(key, _)| key == name);
        assert!(
            at("LARP_FRAME_RATE") < at("LARP_CONTROLS"),
            "the flag is applied after the cap: {:?}",
            made.env
        );
        assert_eq!(value_of(&made, "LARP_CONTROLS").as_deref(), Some("pad"));
        assert_eq!(made.log_header, ["flags you set: LARP_CONTROLS=pad"]);
        // "Off" for that name does not strip the cap either.
        settings.larp_flags.remove("LARP_FRAME_RATE");
        settings.larp_flags_off.insert("LARP_FRAME_RATE".into());
        let made = spec_full(&settings, &Inherited::default()).expect("a spec");
        assert_eq!(value_of(&made, "LARP_FRAME_RATE").as_deref(), Some("120"));
        assert!(made.env_remove.is_empty(), "{:?}", made.env_remove);
    }

    /// The AMD face fix (larp #39) is passed (here: the build is not known),
    /// after the shader and FSR pairs and before the options — unless the
    /// user's own environment sets `LARP_HOST_MAX_WAVE` or `LARP_HOST_WAVE`
    /// (not empty).
    #[test]
    fn the_amd_face_fix_is_passed_unless_the_user_chose_a_wave_size() {
        let pair = |k: &str, v: &str| (k.to_string(), v.to_string());
        assert_eq!(
            larp_host_max_wave(None, None, None),
            Some(pair("LARP_HOST_MAX_WAVE", "32"))
        );
        // The user's own value of either variable: nothing added.
        assert_eq!(larp_host_max_wave(Some(OsStr::new("64")), None, None), None);
        assert_eq!(larp_host_max_wave(None, Some(OsStr::new("32")), None), None);
        assert_eq!(
            larp_host_max_wave(Some(OsStr::new("64")), Some(OsStr::new("64")), None),
            None
        );
        // An empty value is no choice.
        assert_eq!(
            larp_host_max_wave(Some(OsStr::new("")), Some(OsStr::new("")), None),
            Some(pair("LARP_HOST_MAX_WAVE", "32"))
        );
        let (_dir, settings) = larp_fixture();
        // In the spec: first of the (here only) pairs, before the options.
        let made = spec_with(&settings, None, None, None, None).expect("a spec");
        assert_eq!(made.env, default_larp_env());
        assert_eq!(made.env[0], pair("LARP_HOST_MAX_WAVE", "32"));
        // A user's own LARP_HOST_MAX_WAVE=64 suppresses ours.
        let made = spec_with(&settings, None, None, Some(OsStr::new("64")), None).expect("a spec");
        assert_eq!(made.env, [pair("LARP_DISPLAY_MODE", "borderless")]);
        // So does LARP_HOST_WAVE.
        let made = spec_with(&settings, None, None, None, Some(OsStr::new("32"))).expect("a spec");
        assert_eq!(made.env, [pair("LARP_DISPLAY_MODE", "borderless")]);
    }

    /// The face fix is the AMD build's: passed for the AMD build and when the
    /// build is not known (a source build, no BUILD.txt), not for the
    /// standard (NVIDIA) or Intel Arc build, which read the card's wave size
    /// themselves. The user's own value still wins in every case.
    #[test]
    fn the_face_fix_is_not_passed_with_the_standard_build() {
        let pair = |k: &str, v: &str| (k.to_string(), v.to_string());
        let wave = |max: Option<&str>, wave: Option<&str>, build| {
            larp_host_max_wave(max.map(OsStr::new), wave.map(OsStr::new), build)
        };
        assert_eq!(wave(None, None, Some(Flavor::Standard)), None);
        assert_eq!(wave(None, None, Some(Flavor::Arc)), None);
        assert_eq!(
            wave(None, None, Some(Flavor::Amd)),
            Some(pair("LARP_HOST_MAX_WAVE", "32"))
        );
        assert_eq!(
            wave(None, None, None),
            Some(pair("LARP_HOST_MAX_WAVE", "32"))
        );
        for build in [
            None,
            Some(Flavor::Amd),
            Some(Flavor::Arc),
            Some(Flavor::Standard),
        ] {
            assert_eq!(wave(Some("64"), None, build), None, "{build:?}");
            assert_eq!(wave(None, Some("32"), build), None, "{build:?}");
        }
        // In the spec: only the build decides (the fixture's BUILD.txt is not
        // read by `spec_full`; `spec_in` and `automatic_env` read it).
        let (_dir, mut settings, _root) = package_fixture();
        for (build, passed) in [
            (None, true),
            (Some(Flavor::Amd), true),
            (Some(Flavor::Arc), false),
            (Some(Flavor::Standard), false),
        ] {
            let inherited = Inherited {
                build,
                ..Default::default()
            };
            let made = spec_full(&settings, &inherited).expect("a spec");
            assert_eq!(
                value_of(&made, "LARP_HOST_MAX_WAVE").is_some(),
                passed,
                "{build:?}"
            );
        }
        // The user's own value from the Flags page is applied even with the
        // standard build (the page's own choice stays the user's); and so is
        // the environment's, which is inherited untouched.
        settings
            .larp_flags
            .insert("LARP_HOST_MAX_WAVE".into(), "64".into());
        let standard = Inherited {
            build: Some(Flavor::Standard),
            ..Default::default()
        };
        let made = spec_full(&settings, &standard).expect("a spec");
        assert_eq!(value_of(&made, "LARP_HOST_MAX_WAVE").as_deref(), Some("64"));
    }

    /// The build comes from the package larp.exe belongs to: the launcher's
    /// marker, else BUILD.txt (the LarpCity first line too); a source build
    /// or no larp.exe says nothing. The launch's own spec and the Flags
    /// page's "Automatic:" list follow it.
    #[test]
    fn the_installed_build_decides_the_face_fix_in_the_launch_and_the_page() {
        let own = std::env::var_os("LARP_HOST_MAX_WAVE").is_some()
            || std::env::var_os("LARP_HOST_WAVE").is_some();
        let (_dir, settings, root) = package_fixture();
        let exe = settings.resolved_larp_exe().expect("the package's exe");
        let passes = |settings: &Settings| {
            let made = build_spec(settings).expect("a spec");
            let auto = automatic_env(settings);
            assert_eq!(
                made.env.iter().any(|(k, _)| k == "LARP_HOST_MAX_WAVE"),
                auto.iter().any(|(k, _)| k == "LARP_HOST_MAX_WAVE"),
                "the page and the launch agree"
            );
            auto.iter().any(|(k, _)| k == "LARP_HOST_MAX_WAVE")
        };
        // The AMD package of the fixture.
        assert_eq!(installed_build(Some(&exe)), Some(Flavor::Amd));
        assert!(own || passes(&settings));
        // A standard (NVIDIA) package, by its LarpCity BUILD.txt.
        std::fs::write(
            root.join("BUILD.txt"),
            "LarpCity v1.2.4 - Windows NVIDIA (UPDATE)\n",
        )
        .expect("build");
        assert_eq!(installed_build(Some(&exe)), Some(Flavor::Standard));
        assert!(own || !passes(&settings));
        // The launcher's marker wins over BUILD.txt.
        let marker = |build| crate::larp_release::Installed {
            tag: "v1.2.4".into(),
            build,
            asset: String::new(),
            sha256: String::new(),
            installed_at: 0,
        };
        crate::larp_release::write_marker(&root, &marker(Flavor::Amd)).expect("marker");
        assert_eq!(installed_build(Some(&exe)), Some(Flavor::Amd));
        assert!(own || passes(&settings));
        // A package that says nothing, a source build and no larp.exe at all.
        std::fs::remove_file(root.join("BUILD.txt")).expect("rm");
        std::fs::remove_file(root.join(crate::larp_release::MARKER_NAME)).expect("rm");
        assert_eq!(installed_build(Some(&exe)), None);
        let (_d2, source, _release) = package_and_source();
        let source_exe = source.resolved_larp_exe().expect("a source build's exe");
        assert_eq!(installed_build(Some(&source_exe)), None);
        assert_eq!(installed_build(None), None);
    }

    /// The command that would be run sets only the spec's environment (the
    /// larp options) and removes nothing, so the user's own `LARP_*` pass
    /// through.
    #[test]
    fn the_larp_command_sets_only_the_spec_env_and_keeps_larp_variables() {
        let (dir, settings) = larp_fixture();
        let made = spec(&settings).expect("a larp spec");
        let log = File::create(dir.path().join("out.log")).expect("a log");
        let log_again = log.try_clone().expect("a second handle");
        for streams in [Streams::Null, Streams::Log(log, log_again)] {
            let command = build_command(&made, streams).expect("a command");
            assert_eq!(command.get_program(), dir.path().join("larp.exe"));
            assert_eq!(
                command
                    .get_args()
                    .map(|arg| arg.to_string_lossy().into_owned())
                    .collect::<Vec<_>>(),
                made.args
            );
            assert_eq!(command.get_current_dir(), Some(dir.path()));
            for (name, value) in command.get_envs() {
                let name = name.to_string_lossy();
                match value {
                    Some(value) => assert!(
                        made.env
                            .iter()
                            .any(|(k, v)| *k == *name && v.as_str() == value.to_string_lossy()),
                        "a set variable must come from the spec, got {name}"
                    ),
                    None => panic!("the command removes nothing, got {name}"),
                }
            }
            assert!(
                command.get_envs().any(|(name, value)| {
                    name == "LARP_DISPLAY_MODE" && value == Some(OsStr::new("borderless"))
                }),
                "the command carries the display mode"
            );
        }
    }

    /// Without a larp.exe or without a game the launch says what is missing.
    #[test]
    fn the_larp_spec_names_what_is_missing() {
        let (dir, mut settings) = larp_fixture();
        // No game: an empty folder to look in (larp.exe stays found).
        let empty = dir.path().join("empty");
        std::fs::create_dir_all(&empty).expect("an empty folder");
        settings.game_dir = Some(empty);
        let Err(err) = spec(&settings) else {
            panic!("no game must be an error");
        };
        assert_eq!(err.to_string(), "No game executable selected.");
        // The chosen file is missing and the (temp) home has no larp.exe.
        settings.game_dir = Some(dir.path().to_path_buf());
        settings.larp_exe = Some(dir.path().join("missing").join("larp.exe"));
        let Err(err) = spec(&settings) else {
            panic!("no larp.exe must be an error");
        };
        assert!(err.to_string().starts_with("larp.exe not found"), "{err}");
    }

    /// The preflight lists the larp.exe line when it is there, and a failing one when it is not.
    #[test]
    fn the_larp_preflight_lists_larp_exe() {
        let (dir, mut settings) = larp_fixture();
        // larp's D3D12 runtime and replacement shaders beside it, and the
        // game's own config beside the game exe, so that the whole
        // preflight holds.
        std::fs::create_dir_all(dir.path().join("D3D12")).expect("D3D12");
        std::fs::write(dir.path().join("D3D12").join("D3D12Core.dll"), b"MZ").expect("a core dll");
        std::fs::create_dir_all(dir.path().join("shader-replace")).expect("shader-replace");
        std::fs::write(dir.path().join("MicrosoftGame.Config"), b"<Game/>").expect("a config");
        let pre = preflight(&settings, &Vec::new());
        assert!(pre.ok, "{:?}", pre.lines);
        assert!(
            pre.lines
                .iter()
                .any(|(holds, text)| *holds && text.starts_with("Game files")),
            "{:?}",
            pre.lines
        );
        assert!(
            pre.lines
                .iter()
                .any(|(holds, text)| *holds && text.starts_with("larp.exe")),
            "{:?}",
            pre.lines
        );
        assert!(
            pre.lines
                .iter()
                .any(|(holds, text)| *holds && text.starts_with("D3D12 runtime")),
            "{:?}",
            pre.lines
        );
        assert!(
            pre.lines
                .iter()
                .any(|(holds, text)| *holds && text.starts_with("Replacement shaders")),
            "{:?}",
            pre.lines
        );
        // FSR and SDL3 are optional: their lines are there and hold, with or
        // without the runtime (the fixture has neither, so the preflight
        // above is `ok` without them).
        for prefix in ["FSR", "SDL3"] {
            assert!(
                pre.lines
                    .iter()
                    .any(|(holds, text)| *holds && text.starts_with(prefix)),
                "{prefix}: {:?}",
                pre.lines
            );
        }
        assert!(
            !pre.lines
                .iter()
                .any(|(_, text)| text.starts_with("GTA6.exe"))
        );
        // The chosen file is missing and the (temp) home has no larp.exe.
        settings.larp_exe = Some(dir.path().join("missing").join("larp.exe"));
        let pre = preflight(&settings, &Vec::new());
        assert!(!pre.ok);
        assert!(
            pre.lines
                .iter()
                .any(|(holds, text)| !*holds && text.starts_with("larp was moved or deleted")),
            "{:?}",
            pre.lines
        );
    }

    /// larp's build layout in a temp tree: `<root>\target\release\larp.exe`.
    fn larp_tree() -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().expect("a temp dir");
        let release = root.path().join("target").join("release");
        std::fs::create_dir_all(&release).expect("target and release");
        let exe = release.join("larp.exe");
        std::fs::write(&exe, b"MZ").expect("a fake larp");
        (root, exe)
    }

    /// The build writes shaders to `<exe dir>\..\shader-replace`, which
    /// larp does not look at: the launch points it there — unless the user
    /// set `LARP_SHADER_REPLACE` or one of larp's own two folders exists.
    #[test]
    fn larp_shader_replace_is_found_only_when_larp_would_not() {
        let (root, exe) = larp_tree();
        let release = root.path().join("target").join("release");
        let build = root.path().join("target").join("shader-replace");
        assert_eq!(larp_shader_replace(&exe, None), None, "nothing anywhere");
        std::fs::create_dir_all(&build).expect("the build's folder");
        assert_eq!(larp_shader_replace(&exe, None), Some(build.clone()));
        // An empty inherited value is as good as unset; a real one wins.
        assert_eq!(
            larp_shader_replace(&exe, Some(OsStr::new(""))),
            Some(build.clone())
        );
        assert_eq!(
            larp_shader_replace(&exe, Some(OsStr::new(r"D:\mine"))),
            None,
            "the user's own value is left alone"
        );
        // larp's own folders: it finds those itself.
        std::fs::create_dir_all(release.join("shader-replace")).expect("exe dir folder");
        assert_eq!(larp_shader_replace(&exe, None), None, "<exe dir>");
        std::fs::remove_dir(release.join("shader-replace")).expect("removed");
        std::fs::create_dir_all(root.path().join("shader-replace")).expect("two up folder");
        assert_eq!(larp_shader_replace(&exe, None), None, "<exe dir>\\..\\..");
        std::fs::remove_dir(root.path().join("shader-replace")).expect("removed");
        // A file of that name is not a folder.
        std::fs::remove_dir(&build).expect("removed");
        std::fs::write(&build, b"x").expect("a file named like the folder");
        assert_eq!(larp_shader_replace(&exe, None), None, "a file is no folder");
    }

    /// The larp spec carries `LARP_SHADER_REPLACE` (before the larp options)
    /// when larp would not find its shaders, and the command passes it on.
    #[test]
    fn the_larp_spec_adds_the_shader_folder_only_when_needed() {
        let (root, exe) = larp_tree();
        let build = root.path().join("target").join("shader-replace");
        std::fs::create_dir_all(&build).expect("the build's folder");
        let game_dir = root.path().join("game");
        std::fs::create_dir_all(&game_dir).expect("the game folder");
        std::fs::write(game_dir.join("game_scarlett_master.exe"), b"MZ").expect("a game");
        let settings = Settings {
            larp_exe: Some(exe.clone()),
            game_dir: Some(game_dir),
            ..Default::default()
        };
        let made = spec_with(&settings, None, None, None, None).expect("a larp spec");
        let mut with_folder = vec![(
            "LARP_SHADER_REPLACE".to_string(),
            build.display().to_string(),
        )];
        with_folder.extend(default_larp_env());
        assert_eq!(made.env, with_folder, "the folder first, then the options");
        assert_eq!(made.args.len(), 3, "still run <game> --execute");
        assert_eq!(
            (made.args[0].as_str(), made.args[2].as_str()),
            ("run", "--execute")
        );
        let command = build_command(&made, Streams::Null).expect("a command");
        assert!(
            command.get_envs().any(|(name, value)| {
                name == "LARP_SHADER_REPLACE" && value == Some(build.as_os_str())
            }),
            "the command carries the folder"
        );
        // The user's own value: no folder added, the options stay.
        let made =
            spec_with(&settings, Some(OsStr::new(r"D:\mine")), None, None, None).expect("a spec");
        assert_eq!(made.env, default_larp_env());
        // One of larp's own folders there: no folder added either.
        std::fs::create_dir_all(exe.parent().expect("a dir").join("shader-replace"))
            .expect("exe dir folder");
        let made = spec_with(&settings, None, None, None, None).expect("a spec");
        assert_eq!(made.env, default_larp_env());
    }

    /// With every launcher option set, the spec's environment is the shader
    /// folder, the face fix and the display mode: the six options that live
    /// in larp's settings.ini (frame rate, upscaler, quality, frame
    /// generation, Reflex, textures) add no environment whatever the
    /// launcher's own migration-source fields hold, and no arguments.
    #[test]
    fn the_larp_spec_carries_every_option() {
        let (root, exe) = larp_tree();
        let build = root.path().join("target").join("shader-replace");
        std::fs::create_dir_all(&build).expect("the build's folder");
        let game_dir = root.path().join("game");
        std::fs::create_dir_all(&game_dir).expect("the game folder");
        std::fs::write(game_dir.join("game_scarlett_master.exe"), b"MZ").expect("a game");
        let mut settings = Settings {
            larp_exe: Some(exe),
            game_dir: Some(game_dir),
            larp: LarpOptions {
                display: LarpDisplay::Fullscreen,
                fps_cap: LarpFpsCap::Fps60,
                upscaler: LarpUpscaler::Dlss,
                upscaler_quality: LarpUpscalerQuality::Balanced,
                frame_generation: LarpFrameGen::X4,
                ..Default::default()
            },
            ..Default::default()
        };
        let pair = |k: &str, v: &str| (k.to_string(), v.to_string());
        let made = spec_with(&settings, None, None, None, None).expect("a larp spec");
        // (The options above name the old Fullscreen: larp has no exclusive
        // fullscreen, so it is passed as borderless.)
        assert_eq!(
            made.env,
            [
                pair("LARP_SHADER_REPLACE", &build.display().to_string()),
                pair("LARP_HOST_MAX_WAVE", "32"),
                pair("LARP_DISPLAY_MODE", "borderless"),
            ]
        );
        assert_eq!(made.args.len(), 3, "the options are not arguments");
        // Quiet logs add `LARP_LOG`, after the display mode.
        settings.larp.quiet_logs = true;
        let made = spec_with(&settings, None, None, None, None).expect("a larp spec");
        assert_eq!(
            made.env[2..],
            [
                pair("LARP_DISPLAY_MODE", "borderless"),
                pair("LARP_LOG", "warn")
            ]
        );
        settings.larp.quiet_logs = false;
        // The upscaler off changes nothing here.
        settings.larp.upscaler = LarpUpscaler::Off;
        let made =
            spec_with(&settings, Some(OsStr::new(r"D:\mine")), None, None, None).expect("a spec");
        assert_eq!(
            made.env,
            [
                pair("LARP_HOST_MAX_WAVE", "32"),
                pair("LARP_DISPLAY_MODE", "borderless"),
            ]
        );
        // The command carries them all, and `spec` agrees with `spec`.
        let command = build_command(&made, Streams::Null).expect("a command");
        for (key, value) in &made.env {
            assert!(
                command
                    .get_envs()
                    .any(|(name, set)| name == key.as_str() && set == Some(OsStr::new(value))),
                "{key} reaches the command"
            );
        }
    }

    /// The D3D12 runtime line: larp's `D3D12SDKPath` is `.\D3D12\`, so
    /// `D3D12Core.dll` must be a file there.
    #[test]
    fn the_larp_preflight_checks_the_d3d12_runtime() {
        let (_root, exe) = larp_tree();
        let runtime = exe.parent().expect("a dir").join("D3D12");
        // The shader line is out of the picture: the user's own value.
        let own = Some(OsStr::new(r"D:\mine"));
        let lines = larp_preflight_lines(&exe, own);
        assert_eq!(lines.len(), 3, "file, runtime, shaders: {lines:?}");
        assert!(lines[0].0 && lines[0].1.starts_with("larp.exe"));
        assert_eq!(
            lines[1],
            (
                false,
                format!(
                    "larp's D3D12 runtime is missing: put D3D12Core.dll and d3d12SDKLayers.dll (Agility SDK 1.620) in {}",
                    runtime.display()
                )
            )
        );
        // The folder alone is not enough.
        std::fs::create_dir_all(&runtime).expect("the D3D12 folder");
        assert!(!larp_preflight_lines(&exe, own)[1].0);
        std::fs::write(runtime.join("D3D12Core.dll"), b"MZ").expect("a core dll");
        assert_eq!(
            larp_preflight_lines(&exe, own)[1],
            (true, format!("D3D12 runtime {}", runtime.display()))
        );
    }

    /// The replacement-shaders line: it holds when larp will find a folder
    /// (its own two, the build's, or the user's `LARP_SHADER_REPLACE`) and
    /// otherwise names the folders looked at.
    #[test]
    fn the_larp_preflight_checks_the_replacement_shaders() {
        let (root, exe) = larp_tree();
        let release = root.path().join("target").join("release");
        let up_two = root.path().join("shader-replace");
        let build = root.path().join("target").join("shader-replace");
        let (holds, text) = larp_shader_line(&exe, None);
        assert!(!holds);
        assert!(
            text.starts_with("No replacement shaders: none of these folders exists:"),
            "{text}"
        );
        for folder in [release.join("shader-replace"), up_two, build.clone()] {
            assert!(text.contains(&folder.display().to_string()), "{text}");
        }
        // The build's folder (the launch passes it on).
        std::fs::create_dir_all(&build).expect("the build's folder");
        assert_eq!(
            larp_shader_line(&exe, None),
            (true, format!("Replacement shaders {}", build.display()))
        );
        // larp's own folder comes first.
        std::fs::create_dir_all(release.join("shader-replace")).expect("exe dir folder");
        assert_eq!(
            larp_shader_line(&exe, None),
            (
                true,
                format!(
                    "Replacement shaders {}",
                    release.join("shader-replace").display()
                )
            )
        );
        // The user's own value holds, an empty one does not count.
        let (holds, text) = larp_shader_line(&exe, Some(OsStr::new(r"D:\mine")));
        assert!(holds && text.contains(r"D:\mine") && text.contains("LARP_SHADER_REPLACE"));
        std::fs::remove_dir(release.join("shader-replace")).expect("removed");
        std::fs::remove_dir(&build).expect("removed");
        assert!(!larp_shader_line(&exe, Some(OsStr::new(""))).0);
    }

    /// The "Game files" line: larp mounts the game exe's folder, so
    /// `MicrosoftGame.config` (in any case) must be a file beside the exe.
    #[test]
    fn the_larp_game_files_line_wants_the_config_beside_the_exe() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let game = dir.path().join("game_scarlett_master.exe");
        std::fs::write(&game, b"MZ").expect("a lone exe");
        let missing = format!(
            "larp needs the game's files next to the exe: no MicrosoftGame.config in {} — pick the exe inside the game's folder, or click Auto",
            dir.path().display()
        );
        assert_eq!(larp_game_files_line(&game), (false, missing.clone()));
        // A folder of that name is not the file.
        std::fs::create_dir_all(dir.path().join("MicrosoftGame.config")).expect("a folder");
        assert_eq!(larp_game_files_line(&game), (false, missing.clone()));
        std::fs::remove_dir(dir.path().join("MicrosoftGame.config")).expect("removed");
        // The name is compared without regard to case: the real one is
        // `MicrosoftGame.Config`.
        for name in [
            "MicrosoftGame.Config",
            "MicrosoftGame.config",
            "MICROSOFTGAME.CONFIG",
        ] {
            std::fs::write(dir.path().join(name), b"<Game/>").expect("a config");
            assert_eq!(
                larp_game_files_line(&game),
                (true, format!("Game files {}", dir.path().display())),
                "{name}"
            );
            std::fs::remove_file(dir.path().join(name)).expect("removed");
        }
        // A near name does not count.
        std::fs::write(dir.path().join("MicrosoftGame.config.bak"), b"x").expect("a near name");
        assert_eq!(larp_game_files_line(&game), (false, missing));
    }

    /// A saved lone exe (a folder holding only the exe) blocks the launch
    /// with the Game files line, and clearing it (Auto) lets the game
    /// folder's own exe — which has its files — through.
    #[test]
    fn a_lone_game_exe_blocks_the_larp_preflight_until_auto() {
        let (dir, mut settings) = larp_fixture();
        std::fs::create_dir_all(dir.path().join("D3D12")).expect("D3D12");
        std::fs::write(dir.path().join("D3D12").join("D3D12Core.dll"), b"MZ").expect("a core dll");
        std::fs::create_dir_all(dir.path().join("shader-replace")).expect("shader-replace");
        let game_dir = dir.path().join("Game");
        std::fs::create_dir_all(&game_dir).expect("the game folder");
        std::fs::write(game_dir.join("game_scarlett_master.exe"), b"MZ").expect("the title");
        std::fs::write(game_dir.join("MicrosoftGame.Config"), b"<Game/>").expect("its config");
        let lone = dir.path().join("lone");
        std::fs::create_dir_all(&lone).expect("the lone folder");
        std::fs::write(lone.join("game_scarlett_master.exe"), b"MZ").expect("a lone exe");
        settings.game_dir = Some(game_dir.clone());
        settings.game_exe = Some(lone.join("game_scarlett_master.exe"));

        let pre = preflight(&settings, &Vec::new());
        assert!(!pre.ok, "the lone exe must block: {:?}", pre.lines);
        assert!(
            pre.lines.iter().any(|(holds, text)| !*holds
                && text.starts_with("larp needs the game's files next to the exe")
                && text.contains(&lone.display().to_string())),
            "{:?}",
            pre.lines
        );
        // The larp.exe, D3D12 and shader lines are fine: only the game files fail.
        assert_eq!(
            pre.lines.iter().filter(|(holds, _)| !*holds).count(),
            1,
            "{:?}",
            pre.lines
        );
        // Auto: the game folder's exe, with its files.
        settings.game_exe = None;
        let pre = preflight(&settings, &Vec::new());
        assert!(pre.ok, "{:?}", pre.lines);
        assert!(
            pre.lines.iter().any(
                |(holds, text)| *holds && *text == format!("Game files {}", game_dir.display())
            ),
            "{:?}",
            pre.lines
        );
        // No game at all: the existing line says so, no Game files line.
        settings.game_dir = None;
        let pre = preflight(&settings, &Vec::new());
        assert!(!pre.ok);
        assert!(
            !pre.lines
                .iter()
                .any(|(_, text)| text.contains("Game files"))
        );
    }

    /// Puts a FidelityFX loader into `<exe dir>\fsr` of a larp tree.
    fn stage_fsr(exe: &Path) -> PathBuf {
        let folder = exe.parent().expect("a dir").join("fsr");
        std::fs::create_dir_all(&folder).expect("the fsr folder");
        std::fs::write(folder.join(FSR_LOADER), b"MZ").expect("a loader");
        folder
    }

    /// The FidelityFX folder beside larp.exe is passed on only when it holds
    /// the loader DLL larp loads and the user set no `LARP_FSR_PATH`.
    #[test]
    fn larp_fsr_path_needs_the_loader_and_no_user_value() {
        let (_root, exe) = larp_tree();
        let folder = exe.parent().expect("a dir").join("fsr");
        assert_eq!(larp_fsr_path(&exe, None), None, "no fsr folder");
        // The folder alone, or without the loader, is not enough.
        std::fs::create_dir_all(&folder).expect("the fsr folder");
        assert_eq!(larp_fsr_path(&exe, None), None, "no loader in it");
        std::fs::write(folder.join("amd_fidelityfx_upscaler_dx12.dll"), b"MZ").expect("an effect");
        assert_eq!(
            larp_fsr_path(&exe, None),
            None,
            "an effect DLL is not the loader"
        );
        // A folder named like the loader is not the file.
        std::fs::create_dir_all(folder.join(FSR_LOADER)).expect("a folder named like it");
        assert_eq!(larp_fsr_path(&exe, None), None, "a folder is not a file");
        std::fs::remove_dir(folder.join(FSR_LOADER)).expect("removed");
        // With the loader: the folder.
        std::fs::write(folder.join(FSR_LOADER), b"MZ").expect("a loader");
        assert_eq!(larp_fsr_path(&exe, None), Some(folder.clone()));
        // Unset, empty or blank counts as unset (larp trims it); a real value wins.
        assert_eq!(
            larp_fsr_path(&exe, Some(OsStr::new(""))),
            Some(folder.clone())
        );
        assert_eq!(
            larp_fsr_path(&exe, Some(OsStr::new("  "))),
            Some(folder.clone())
        );
        assert_eq!(
            larp_fsr_path(&exe, Some(OsStr::new(r"D:\mine\fsr"))),
            None,
            "the user's own value is left alone"
        );
    }

    /// The spec's environment order: `LARP_SHADER_REPLACE`, `LARP_FSR_PATH`,
    /// `LARP_HOST_MAX_WAVE`, then the Graphics options; each left out where
    /// larp would find the thing itself or the user set it.
    #[test]
    fn the_larp_spec_orders_shader_fsr_then_options() {
        let (root, exe) = larp_tree();
        let build = root.path().join("target").join("shader-replace");
        std::fs::create_dir_all(&build).expect("the build's folder");
        let fsr = stage_fsr(&exe);
        let game_dir = root.path().join("game");
        std::fs::create_dir_all(&game_dir).expect("the game folder");
        std::fs::write(game_dir.join("game_scarlett_master.exe"), b"MZ").expect("a game");
        let settings = Settings {
            larp_exe: Some(exe.clone()),
            game_dir: Some(game_dir),
            larp: LarpOptions {
                display: LarpDisplay::Windowed,
                quiet_logs: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let pair = |k: &str, v: &str| (k.to_string(), v.to_string());
        let shader = pair("LARP_SHADER_REPLACE", &build.display().to_string());
        let fsr_pair = pair("LARP_FSR_PATH", &fsr.display().to_string());
        let wave = pair("LARP_HOST_MAX_WAVE", "32");
        let options = [
            pair("LARP_DISPLAY_MODE", "windowed"),
            pair("LARP_LOG", "warn"),
        ];
        // Everything: the four groups in order.
        let made = spec_with(&settings, None, None, None, None).expect("a larp spec");
        assert_eq!(
            made.env,
            [
                shader.clone(),
                fsr_pair.clone(),
                wave.clone(),
                options[0].clone(),
                options[1].clone()
            ]
        );
        // The user's own FSR folder: no pair of ours, the rest in order.
        let made = spec_with(
            &settings,
            None,
            Some(OsStr::new(r"D:\mine\fsr")),
            None,
            None,
        )
        .expect("a spec");
        assert_eq!(
            made.env,
            [
                shader.clone(),
                wave.clone(),
                options[0].clone(),
                options[1].clone()
            ]
        );
        // The user's own shader folder: the FSR pair stays, first.
        let made =
            spec_with(&settings, Some(OsStr::new(r"D:\mine")), None, None, None).expect("a spec");
        assert_eq!(
            made.env,
            [
                fsr_pair.clone(),
                wave.clone(),
                options[0].clone(),
                options[1].clone()
            ]
        );
        // Both the user's: the face fix and the options.
        let made = spec_with(
            &settings,
            Some(OsStr::new(r"D:\mine")),
            Some(OsStr::new(r"D:\x")),
            None,
            None,
        )
        .expect("a spec");
        assert_eq!(
            made.env,
            [wave.clone(), options[0].clone(), options[1].clone()]
        );
        // The user's own wave size too: the options alone.
        let made = spec_with(
            &settings,
            Some(OsStr::new(r"D:\mine")),
            Some(OsStr::new(r"D:\x")),
            Some(OsStr::new("64")),
            None,
        )
        .expect("a spec");
        assert_eq!(made.env, [options[0].clone(), options[1].clone()]);
        // No fsr folder: no pair either.
        std::fs::remove_file(fsr.join(FSR_LOADER)).expect("removed");
        let made = spec_with(&settings, None, None, None, None).expect("a spec");
        assert_eq!(
            made.env,
            [shader, wave, options[0].clone(), options[1].clone()]
        );
        // The command carries the FSR variable when it is in the spec.
        std::fs::write(fsr.join(FSR_LOADER), b"MZ").expect("a loader");
        let made =
            spec_with(&settings, Some(OsStr::new(r"D:\mine")), None, None, None).expect("a spec");
        let command = build_command(&made, Streams::Null).expect("a command");
        assert!(
            command
                .get_envs()
                .any(|(name, value)| name == "LARP_FSR_PATH" && value == Some(fsr.as_os_str())),
            "the command carries LARP_FSR_PATH"
        );
    }

    /// The FSR and SDL3 preflight lines always hold: they say what larp will
    /// have, and what it does without.
    #[test]
    fn the_larp_preflight_lists_fsr_and_sdl_and_never_blocks() {
        let (_root, exe) = larp_tree();
        let release = exe.parent().expect("a dir").to_path_buf();
        // Nothing staged: both say so, and both hold.
        assert_eq!(
            larp_optional_lines(&exe, None, None),
            [
                (
                    true,
                    "FSR not found — larp uses the game's own upscaler".to_string()
                ),
                (
                    true,
                    "SDL3.dll not found — DualSense/DS4 via SDL off".to_string()
                ),
            ]
        );
        // Staged: the folder and the DLL's path.
        let fsr = stage_fsr(&exe);
        std::fs::write(release.join("SDL3.dll"), b"MZ").expect("an SDL3");
        assert_eq!(
            larp_optional_lines(&exe, None, None),
            [
                (true, format!("FSR {}", fsr.display())),
                (true, format!("SDL3 {}", release.join("SDL3.dll").display())),
            ]
        );
        // The user's own FSR folder counts when it holds the loader (trailing
        // slashes as larp trims them), and not when it does not — the staged
        // folder is then not used either: larp uses the user's value alone.
        let theirs = release.join("theirs");
        std::fs::create_dir_all(&theirs).expect("their folder");
        let value = format!("{}\\", theirs.display());
        assert_eq!(
            larp_fsr_line(&exe, Some(OsStr::new(&value))),
            (
                true,
                "FSR not found — larp uses the game's own upscaler".to_string()
            )
        );
        std::fs::write(theirs.join(FSR_LOADER), b"MZ").expect("their loader");
        assert_eq!(
            larp_fsr_line(&exe, Some(OsStr::new(&value))),
            (true, format!("FSR {} (LARP_FSR_PATH)", theirs.display()))
        );
        // Blank is unset: the staged folder.
        assert_eq!(
            larp_fsr_line(&exe, Some(OsStr::new(" "))),
            (true, format!("FSR {}", fsr.display()))
        );
        // LARP_SDL_PATH replaces the exe's folder: SDL3.dll beside larp.exe
        // is then not what larp loads.
        let elsewhere = release.join("sdl-elsewhere");
        std::fs::create_dir_all(&elsewhere).expect("another folder");
        assert_eq!(
            larp_sdl_line(&exe, Some(elsewhere.as_os_str())),
            (
                true,
                "SDL3.dll not found — DualSense/DS4 via SDL off".to_string()
            )
        );
        std::fs::write(elsewhere.join("SDL3.dll"), b"MZ").expect("an SDL3 there");
        assert_eq!(
            larp_sdl_line(&exe, Some(elsewhere.as_os_str())),
            (
                true,
                format!("SDL3 {}", elsewhere.join("SDL3.dll").display())
            )
        );
        // An empty LARP_SDL_PATH is unset (larp filters it): beside larp.exe.
        assert_eq!(
            larp_sdl_line(&exe, Some(OsStr::new(""))),
            (true, format!("SDL3 {}", release.join("SDL3.dll").display()))
        );
        // Whatever they find, the lines hold: a launch is never blocked by them.
        assert!(
            larp_optional_lines(&exe, None, None)
                .iter()
                .all(|(holds, _)| *holds)
        );
    }

    // -- package installs ---------------------------------------------------

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().expect("a dir")).expect("dirs");
        std::fs::write(path, b"MZ").expect("a file");
    }

    /// A complete package install (larp's release layout) and a game folder
    /// with its config, as settings that name both.
    fn package_fixture() -> (tempfile::TempDir, Settings, PathBuf) {
        let dir = tempfile::tempdir().expect("a temp dir");
        let root = dir.path().join("larp");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::write(root.join("BUILD.txt"), "larp v1.1.2-amd [AMD] - test\n").expect("build");
        let bin = root.join("bin");
        for file in [
            "larp.exe",
            "D3D12/D3D12Core.dll",
            "fsr/amd_fidelityfx_loader_dx12.dll",
            "fsr/amd_fidelityfx_upscaler_dx12.dll",
            "fsr/amd_fidelityfx_framegeneration_dx12.dll",
            "dlss/nvngx_dlss.dll",
            "dlss/nvngx_dlssg.dll",
            "shader-replace/a/b.cso",
        ] {
            touch(&bin.join(file));
        }
        let game = dir.path().join("Game");
        touch(&game.join("game_scarlett_master.exe"));
        std::fs::write(game.join("MicrosoftGame.Config"), "<Game/>").expect("config");
        let settings = Settings {
            larp_home: Some(root.clone()),
            game_dir: Some(game),
            ..Default::default()
        };
        (dir, settings, root)
    }

    fn pair(key: &str, value: &Path) -> (String, String) {
        (key.to_string(), value.display().to_string())
    }

    #[test]
    fn a_package_install_runs_from_its_root_with_its_own_folders_and_both_upscalers() {
        let (_dir, settings, root) = package_fixture();
        let made = spec_full(&settings, &Inherited::default()).expect("a spec");
        assert_eq!(made.program, root.join("bin").join("larp.exe"));
        assert_eq!(made.cwd, root, "the package root, not bin");
        assert_eq!(made.args[0], "run");
        assert_eq!(made.args[2], "--execute");
        // The order: FSR, DLSS, cache, data, the face fix, then the options.
        // (No shader folder: the package's bin\shader-replace is larp's own.)
        assert_eq!(
            made.env,
            [
                pair("LARP_FSR_PATH", &root.join("bin").join("fsr")),
                pair("LARP_DLSS_PATH", &root.join("bin").join("dlss")),
                pair("LARP_CACHE_DIR", &root.join("cache")),
                shared_data(),
                ("LARP_HOST_MAX_WAVE".to_string(), "32".to_string()),
                ("LARP_DISPLAY_MODE".to_string(), "borderless".to_string()),
            ]
        );
    }

    #[test]
    fn each_new_variable_is_left_alone_when_the_users_own_environment_sets_it() {
        let (_dir, settings, root) = package_fixture();
        let own = OsStr::new("D:\\mine");
        let names = |inherited: &Inherited<'_>| -> Vec<String> {
            spec_full(&settings, inherited)
                .expect("a spec")
                .env
                .into_iter()
                .map(|(key, _)| key)
                .collect()
        };
        let all = names(&Inherited::default());
        for (inherited, missing) in [
            (
                Inherited {
                    dlss: Some(own),
                    ..Default::default()
                },
                "LARP_DLSS_PATH",
            ),
            (
                Inherited {
                    fsr: Some(own),
                    ..Default::default()
                },
                "LARP_FSR_PATH",
            ),
            (
                Inherited {
                    cache_dir: Some(own),
                    ..Default::default()
                },
                "LARP_CACHE_DIR",
            ),
            (
                Inherited {
                    data_dir: Some(own),
                    ..Default::default()
                },
                "LARP_DATA_DIR",
            ),
            (
                Inherited {
                    max_wave: Some(own),
                    ..Default::default()
                },
                "LARP_HOST_MAX_WAVE",
            ),
            (
                Inherited {
                    wave: Some(own),
                    ..Default::default()
                },
                "LARP_HOST_MAX_WAVE",
            ),
        ] {
            let got = names(&inherited);
            let expected: Vec<&String> = all.iter().filter(|n| n.as_str() != missing).collect();
            assert_eq!(
                got.iter().collect::<Vec<_>>(),
                expected,
                "without {missing}"
            );
        }
        // A blank value is no choice.
        let blank = Inherited {
            dlss: Some(OsStr::new("  ")),
            cache_dir: Some(OsStr::new("")),
            data_dir: Some(OsStr::new("")),
            ..Default::default()
        };
        assert_eq!(names(&blank), all);
        let _ = root;
    }

    #[test]
    fn a_source_build_gets_the_same_spec_as_before_plus_dlss_when_it_has_it() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let exe = dir.path().join("target").join("release").join("larp.exe");
        touch(&exe);
        touch(
            &dir.path()
                .join("target")
                .join("release")
                .join("fsr")
                .join(FSR_LOADER),
        );
        std::fs::create_dir_all(dir.path().join("target").join("shader-replace")).expect("shaders");
        let game = dir.path().join("Game");
        touch(&game.join("game_scarlett_master.exe"));
        let settings = Settings {
            larp_exe: Some(exe.clone()),
            game_dir: Some(game),
            ..Default::default()
        };
        let made = spec_full(&settings, &Inherited::default()).expect("a spec");
        assert_eq!(
            made.cwd,
            exe.parent().expect("a dir"),
            "larp.exe's own folder"
        );
        let keys: Vec<&str> = made.env.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            keys,
            [
                "LARP_SHADER_REPLACE",
                "LARP_FSR_PATH",
                "LARP_DATA_DIR",
                "LARP_HOST_MAX_WAVE",
                "LARP_DISPLAY_MODE"
            ],
            "no cache folder of ours (the saves are shared), no DLSS folder here"
        );
        // The same as the four-argument form every older test uses, which
        // lets the user's own LARP_DATA_DIR be set (so it has no such entry).
        let old = spec_with(&settings, None, None, None, None).expect("a spec");
        let without_saves: Vec<_> = made
            .env
            .iter()
            .filter(|(key, _)| key != "LARP_DATA_DIR")
            .cloned()
            .collect();
        assert_eq!(
            (old.cwd, old.env, old.args),
            (made.cwd.clone(), without_saves, made.args.clone())
        );
        // With a dlss folder beside it, any install gets LARP_DLSS_PATH.
        touch(
            &exe.parent()
                .expect("a dir")
                .join("dlss")
                .join("nvngx_dlss.dll"),
        );
        let with = spec_full(&settings, &Inherited::default()).expect("a spec");
        assert!(
            with.env.contains(&pair(
                "LARP_DLSS_PATH",
                &exe.parent().expect("a dir").join("dlss")
            )),
            "{:?}",
            with.env
        );
        assert!(
            !with.env.iter().any(|(k, _)| k == "LARP_CACHE_DIR"),
            "no cache folder of ours for a source build"
        );
        assert!(with.env.contains(&shared_data()), "the saves are shared");
        assert_eq!(larp_dlss_path(&exe, Some(OsStr::new("D:\\x"))), None);
    }

    #[test]
    fn the_package_folders_are_made_before_a_launch_and_only_for_packages() {
        let (_dir, settings, root) = package_fixture();
        assert!(!root.join("cache").exists());
        let made = spec(&settings).expect("a spec");
        for name in ["cache", "logs"] {
            assert!(root.join(name).is_dir(), "{name}");
        }
        assert!(
            !root.join("data").exists(),
            "the saves are in the shared folder"
        );
        // The shared save folder is made before larp starts.
        assert!(
            crate::settings::shared_saves_dir()
                .expect("a shared folder")
                .is_dir()
        );
        assert_eq!(made.cwd, root);
        // A source build gets none of them.
        let dir = tempfile::tempdir().expect("a temp dir");
        let exe = dir.path().join("target").join("release").join("larp.exe");
        touch(&exe);
        ensure_package_dirs(&exe);
        assert_eq!(
            std::fs::read_dir(dir.path()).expect("a dir").count(),
            1,
            "only target"
        );
    }

    #[test]
    fn the_checks_are_all_ok_for_a_complete_package_without_sdl3() {
        let (_dir, settings, _root) = package_fixture();
        let pre = preflight(&settings, &Vec::new());
        assert!(pre.ok, "{:?}", pre.lines);
        assert!(pre.lines.iter().all(|(holds, _)| *holds), "{:?}", pre.lines);
        let text: Vec<&str> = pre.lines.iter().map(|(_, t)| t.as_str()).collect();
        assert!(text.iter().any(|t| t.starts_with("D3D12 runtime")));
        assert!(text.iter().any(|t| t.starts_with("Replacement shaders")));
        assert!(text.iter().any(|t| t.starts_with("FSR ")));
        assert!(
            text.iter().any(|t| t.starts_with("SDL3.dll not found")),
            "SDL3 is optional"
        );
    }

    #[test]
    fn the_textures_lookup_reads_the_data_folder_it_is_given() {
        let (_dir, settings, root) = package_fixture();
        let data = root.join("data");
        // (A launch's own folder is the shared one, not the package's.)
        assert_eq!(
            larp_data_dir_for_settings(&settings),
            crate::settings::shared_saves_dir()
        );
        let title = data.join("7952987A");
        std::fs::create_dir_all(&title).expect("title");
        std::fs::write(
            settings
                .game_dir
                .as_ref()
                .expect("a game")
                .join("MicrosoftGame.Config"),
            "<Game><TitleId>7952987A</TitleId></Game>",
        )
        .expect("config");
        std::fs::write(
            title.join("settings.ini"),
            "[picture]\n\n; Texture detail. x.\n; Values: default, full, 1 level down, 2 levels down.\ntexture_detail = 1 level down\n",
        )
        .expect("ini");
        // The folder's file is found (one level down reads as Optimized), and
        // the launch still passes no stream budget for it.
        assert_eq!(
            larp_file_textures(&settings, Some(&data)),
            Some(LarpTextures::Optimized)
        );
        let made = spec_in(&settings, Some(&data)).expect("a spec");
        assert!(
            !made.args.iter().any(|arg| arg == "--stream-budget"),
            "{:?}",
            made.args
        );
    }

    // -- the user's own flags (Settings -> Flags) ----------------------------

    fn flag_settings() -> (tempfile::TempDir, Settings, PathBuf) {
        package_fixture()
    }

    fn value_of(spec: &LaunchSpec, key: &str) -> Option<String> {
        spec.env
            .iter()
            .rev()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
    }

    #[test]
    fn no_user_flags_leave_the_spec_exactly_as_it_was() {
        let (_dir, settings, root) = flag_settings();
        let made = spec_full(&settings, &Inherited::default()).expect("a spec");
        assert!(made.env_remove.is_empty());
        assert_eq!(
            made.env,
            [
                pair("LARP_FSR_PATH", &root.join("bin").join("fsr")),
                pair("LARP_DLSS_PATH", &root.join("bin").join("dlss")),
                pair("LARP_CACHE_DIR", &root.join("cache")),
                shared_data(),
                ("LARP_HOST_MAX_WAVE".to_string(), "32".to_string()),
                ("LARP_DISPLAY_MODE".to_string(), "borderless".to_string()),
            ]
        );
        assert_eq!(made.log_header, ["flags you set: none"]);
        // The environment the page shows is the same list.
        assert_eq!(automatic_env(&settings), made.env);
    }

    #[test]
    fn a_value_replaces_an_automatic_or_an_inherited_value_and_adds_new_ones() {
        let (_dir, mut settings, _root) = flag_settings();
        settings
            .larp_flags
            .insert("LARP_HOST_MAX_WAVE".into(), "64".into());
        settings
            .larp_flags
            .insert("LARP_PIPELINE_WAIT_MS".into(), " 8 ".into());
        settings
            .larp_flags
            .insert("LARP_CONTROLS".into(), "mnk".into());
        let made = spec_full(&settings, &Inherited::default()).expect("a spec");
        assert_eq!(value_of(&made, "LARP_HOST_MAX_WAVE").as_deref(), Some("64"));
        assert_eq!(
            made.env
                .iter()
                .filter(|(key, _)| key == "LARP_HOST_MAX_WAVE")
                .count(),
            1,
            "replaced, not doubled"
        );
        assert_eq!(
            value_of(&made, "LARP_PIPELINE_WAIT_MS").as_deref(),
            Some("8"),
            "trimmed"
        );
        assert_eq!(value_of(&made, "LARP_CONTROLS").as_deref(), Some("mnk"));
        assert_eq!(
            value_of(&made, "LARP_DISPLAY_MODE").as_deref(),
            Some("borderless"),
            "the Launch tab's own value stays"
        );
        assert!(made.env_remove.is_empty());
        assert_eq!(
            made.log_header,
            ["flags you set: LARP_CONTROLS=mnk, LARP_HOST_MAX_WAVE=64, LARP_PIPELINE_WAIT_MS=8"]
        );
        // A value for something the user's environment has: the flag wins
        // over what would be inherited (the launcher passes it explicitly).
        let inherited = Inherited {
            cache_dir: Some(OsStr::new("from-environment")),
            ..Default::default()
        };
        settings
            .larp_flags
            .insert("LARP_CACHE_DIR".into(), "mine".into());
        let made = spec_full(&settings, &inherited).expect("a spec");
        assert_eq!(value_of(&made, "LARP_CACHE_DIR").as_deref(), Some("mine"));
        let command = build_command(&made, Streams::Null).expect("a command");
        assert!(
            command
                .get_envs()
                .any(|(name, set)| name == "LARP_CACHE_DIR" && set == Some(OsStr::new("mine")))
        );
    }

    #[test]
    fn an_off_flag_is_removed_and_named_so_an_inherited_value_goes_too() {
        let (_dir, mut settings, _root) = flag_settings();
        settings.larp_flags_off.insert("LARP_HOST_MAX_WAVE".into());
        settings.larp_flags_off.insert("LARP_FSR_PATH".into());
        // One that only the launcher's own environment has.
        settings.larp_flags_off.insert("LARP_NO_MODS".into());
        let made = spec_full(&settings, &Inherited::default()).expect("a spec");
        assert!(value_of(&made, "LARP_HOST_MAX_WAVE").is_none());
        assert!(value_of(&made, "LARP_FSR_PATH").is_none());
        assert_eq!(
            made.env_remove,
            ["LARP_FSR_PATH", "LARP_HOST_MAX_WAVE", "LARP_NO_MODS"]
        );
        assert!(
            value_of(&made, "LARP_DLSS_PATH").is_some(),
            "the others stay"
        );
        assert_eq!(
            made.log_header,
            ["flags you set: LARP_FSR_PATH off, LARP_HOST_MAX_WAVE off, LARP_NO_MODS off"]
        );
        // Off and valued: off wins, and the value is not passed.
        settings
            .larp_flags
            .insert("LARP_NO_MODS".into(), "1".into());
        let made = spec_full(&settings, &Inherited::default()).expect("a spec");
        assert!(value_of(&made, "LARP_NO_MODS").is_none());
        assert!(
            made.env
                .iter()
                .all(|(key, _)| !made.env_remove.contains(key))
        );
    }

    #[test]
    fn bad_names_and_empty_values_in_the_file_are_ignored() {
        let (_dir, mut settings, _root) = flag_settings();
        let plain = spec_full(&settings, &Inherited::default()).expect("a spec");
        for (name, value) in [
            ("PATH", "x"),
            ("larp_x", "1"),
            ("LARP_", "1"),
            ("LARP_OK", "  "),
        ] {
            settings.larp_flags.insert(name.into(), value.into());
        }
        settings.larp_flags_off.insert("PATH".into());
        settings.larp_flags_off.insert("LARP_lower".into());
        let made = spec_full(&settings, &Inherited::default()).expect("a spec");
        assert_eq!(made.env, plain.env);
        assert!(made.env_remove.is_empty(), "{:?}", made.env_remove);
    }

    #[test]
    fn the_command_removes_an_off_flag_from_the_inherited_environment() {
        let (_dir, mut settings, _root) = flag_settings();
        settings.larp_flags_off.insert("LARP_NO_MODS".into());
        let made = spec_full(&settings, &Inherited::default()).expect("a spec");
        let command = build_command(&made, Streams::Null).expect("a command");
        // `env_remove` shows up as a variable set to nothing.
        assert!(
            command
                .get_envs()
                .any(|(name, set)| name == "LARP_NO_MODS" && set.is_none()),
            "{:?}",
            command.get_envs().collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_stored_flag_that_is_really_another_setting_is_not_applied() {
        let (_dir, mut settings, _root) = flag_settings();
        let plain = spec_full(&settings, &Inherited::default()).expect("a spec");
        // A settings.ini option's variable, the launcher's own display mode
        // and log level, stored as values and as "off".
        for (name, value) in [
            ("LARP_TEXTURE_DETAIL", "full"),
            ("LARP_EXPOSURE", "1.5"),
            ("LARP_DISPLAY_MODE", "windowed"),
            ("LARP_LOG", "debug"),
        ] {
            settings.larp_flags.insert(name.into(), value.into());
        }
        settings.larp_flags_off.insert("LARP_FRAME_RATE".into());
        settings.larp_flags_off.insert("LARP_DISPLAY_MODE".into());
        let made = spec_full(&settings, &Inherited::default()).expect("a spec");
        assert_eq!(made.env, plain.env, "nothing was applied");
        assert!(made.env_remove.is_empty(), "{:?}", made.env_remove);
        assert_eq!(
            made.log_header,
            ["flags you set: none"],
            "and the log says so"
        );
        // An applied flag beside them still works.
        settings
            .larp_flags
            .insert("LARP_CONTROLS".into(), "pad".into());
        let made = spec_full(&settings, &Inherited::default()).expect("a spec");
        assert_eq!(value_of(&made, "LARP_CONTROLS").as_deref(), Some("pad"));
        assert!(value_of(&made, "LARP_TEXTURE_DETAIL").is_none());
        assert_eq!(made.log_header, ["flags you set: LARP_CONTROLS=pad"]);
    }

    #[test]
    fn the_names_come_from_the_loaded_settings_ini_when_there_is_one() {
        let (_dir, mut settings, _root) = flag_settings();
        let ini = LarpIni::parse(&format!(
            "{}\n; Future thing. A later option.\n; Values: default, on. Takes effect at once. LARP_FUTURE_THING wins over it.\nfuture = default\n",
            crate::settings::larp_ini::tests::fixture("\n")
        ));
        for name in ["LARP_FUTURE_THING", "LARP_SHARPENING"] {
            settings.larp_flags.insert(name.into(), "1".into());
        }
        // With the file: its own name is skipped, the fallback-only one applies.
        let with = Inherited {
            ini: Some(&ini),
            ..Default::default()
        };
        let made = spec_full(&settings, &with).expect("a spec");
        assert!(value_of(&made, "LARP_FUTURE_THING").is_none());
        assert_eq!(value_of(&made, "LARP_SHARPENING").as_deref(), Some("1"));
        assert_eq!(made.log_header, ["flags you set: LARP_SHARPENING=1"]);
        // Without one: the fallback list decides.
        let made = spec_full(&settings, &Inherited::default()).expect("a spec");
        assert_eq!(value_of(&made, "LARP_FUTURE_THING").as_deref(), Some("1"));
        assert!(value_of(&made, "LARP_SHARPENING").is_none());
    }

    #[test]
    fn spec_reads_the_real_settings_ini_for_the_names() {
        let (_dir, mut settings, root) = flag_settings();
        // The package's data folder holds the game's settings.ini.
        let data = root.join("data");
        let title = data.join("7952987A");
        std::fs::create_dir_all(&title).expect("title");
        std::fs::write(
            settings
                .game_dir
                .as_ref()
                .expect("a game")
                .join("MicrosoftGame.Config"),
            "<Game><TitleId>7952987A</TitleId></Game>",
        )
        .expect("config");
        std::fs::write(
            title.join("settings.ini"),
            "[picture]\n\n; Future thing. A later option.\n; Values: default, on. Takes effect at once. LARP_FUTURE_THING wins over it.\nfuture = default\n",
        )
        .expect("ini");
        settings
            .larp_flags
            .insert("LARP_FUTURE_THING".into(), "on".into());
        settings
            .larp_flags
            .insert("LARP_EXPOSURE".into(), "1".into());
        let made = spec_in(&settings, Some(&data)).expect("a spec");
        assert!(
            value_of(&made, "LARP_FUTURE_THING").is_none(),
            "the file names it"
        );
        assert_eq!(
            value_of(&made, "LARP_EXPOSURE").as_deref(),
            Some("1"),
            "this file does not, so it is a flag here"
        );
    }

    // -- the runtime for source builds -------------------------------------

    /// A package install in `<dir>\larp` with the runtime folders, and a
    /// source build's larp.exe in `<dir>\clone\target\release`.
    fn package_and_source() -> (tempfile::TempDir, Settings, PathBuf) {
        let (dir, mut settings, _root) = package_fixture();
        let release = dir.path().join("clone").join("target").join("release");
        touch(&release.join("larp.exe"));
        settings.larp_exe = Some(release.join("larp.exe"));
        (dir, settings, release)
    }

    #[test]
    fn a_source_build_borrows_the_package_runtime_and_the_check_stops_complaining() {
        let (_dir, settings, release) = package_and_source();
        // Missing, with a package to borrow from: no "install larp" hint.
        assert!(!runtime_hint_needed(
            &settings,
            settings.larp_exe.as_ref().expect("an exe")
        ));
        let mut copied = borrow_runtime(&settings);
        copied.sort();
        assert!(
            copied.iter().any(|f| f.ends_with("D3D12Core.dll")),
            "{copied:?}"
        );
        assert!(
            copied.iter().any(|f| f.contains("nvngx_dlss.dll")),
            "{copied:?}"
        );
        assert!(release.join("D3D12").join("D3D12Core.dll").is_file());
        assert!(release.join("fsr").join(FSR_LOADER).is_file());
        assert!(release.join("dlss").join("nvngx_dlss.dll").is_file());
        // Nothing left to borrow; a file of the build is never overwritten.
        std::fs::write(release.join("dlss").join("nvngx_dlss.dll"), b"mine").expect("mine");
        assert!(borrow_runtime(&settings).is_empty());
        assert_eq!(
            std::fs::read(release.join("dlss").join("nvngx_dlss.dll")).expect("file"),
            b"mine"
        );
        // The checks are fine now.
        let lines = larp_preflight_lines(settings.larp_exe.as_ref().expect("an exe"), None);
        assert!(
            lines
                .iter()
                .any(|(holds, text)| *holds && text.starts_with("D3D12 runtime")),
            "{lines:?}"
        );
    }

    #[test]
    fn without_a_package_a_source_build_is_told_to_install_larp_once() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let release = dir.path().join("clone").join("target").join("release");
        touch(&release.join("larp.exe"));
        let game = dir.path().join("Game");
        touch(&game.join("game_scarlett_master.exe"));
        std::fs::write(game.join("MicrosoftGame.Config"), "<Game/>").expect("config");
        let settings = Settings {
            larp_exe: Some(release.join("larp.exe")),
            larp_home: Some(dir.path().join("no-package-here")),
            game_dir: Some(game),
            ..Default::default()
        };
        assert!(borrow_runtime(&settings).is_empty());
        assert!(runtime_hint_needed(&settings, &release.join("larp.exe")));
        let made = preflight(&settings, &[]);
        assert!(
            made.lines.contains(&(
                false,
                "Install larp once from Setup (one click) to get D3D12, FSR and DLSS for source builds"
                    .to_string()
            )),
            "{:?}",
            made.lines
        );
        assert!(!made.ok);
        // A build that has the runtime itself needs no hint, nor does a package.
        touch(&release.join("D3D12").join("D3D12Core.dll"));
        assert!(!runtime_hint_needed(&settings, &release.join("larp.exe")));
        let (_d, package, _root) = package_fixture();
        let exe = package.resolved_larp_exe().expect("the package's exe");
        assert!(!runtime_hint_needed(&package, &exe));
        assert!(
            borrow_runtime(&package).is_empty(),
            "a package borrows nothing"
        );
    }

    #[test]
    fn the_shared_saves_folder_is_always_passed_and_the_user_can_override_it() {
        let shared = shared_data();
        // A package install and a source build get the same save folder.
        let (_d, mut settings, _root) = package_fixture();
        let made = spec_full(&settings, &Inherited::default()).expect("a spec");
        assert_eq!(value_of(&made, "LARP_DATA_DIR"), Some(shared.1.clone()));
        let (_d2, source, _release) = package_and_source();
        let made = spec_full(&source, &Inherited::default()).expect("a spec");
        assert_eq!(value_of(&made, "LARP_DATA_DIR"), Some(shared.1.clone()));
        assert_eq!(
            automatic_env(&source)
                .iter()
                .find(|(k, _)| k == "LARP_DATA_DIR"),
            Some(&shared)
        );
        // The user's own environment keeps its value (and is not repeated).
        let own = Inherited {
            data_dir: Some(OsStr::new("the-users-own")),
            ..Default::default()
        };
        let made = spec_full(&settings, &own).expect("a spec");
        assert_eq!(value_of(&made, "LARP_DATA_DIR"), None);
        // A value on the Flags tab replaces it, even over the environment's.
        settings
            .larp_flags
            .insert("LARP_DATA_DIR".into(), "flag-folder".into());
        for inherited in [Inherited::default(), own] {
            let made = spec_full(&settings, &inherited).expect("a spec");
            assert_eq!(
                value_of(&made, "LARP_DATA_DIR").as_deref(),
                Some("flag-folder")
            );
        }
        // Off: not passed at all, and removed from the child's environment.
        settings.larp_flags.clear();
        settings.larp_flags_off.insert("LARP_DATA_DIR".into());
        let made = spec_full(&settings, &Inherited::default()).expect("a spec");
        assert_eq!(value_of(&made, "LARP_DATA_DIR"), None);
        assert_eq!(made.env_remove, ["LARP_DATA_DIR"]);
    }

    #[test]
    fn the_data_folder_is_made_before_larp_starts() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let saves = dir.path().join("AppData").join("larp").join("data");
        let env = vec![
            ("LARP_LOG".to_string(), "warn".to_string()),
            ("LARP_DATA_DIR".to_string(), saves.display().to_string()),
        ];
        assert!(!saves.exists());
        ensure_data_dir(&env);
        assert!(saves.is_dir());
        // No data entry: nothing is made.
        ensure_data_dir(&[("LARP_LOG".to_string(), "warn".to_string())]);
    }
}
