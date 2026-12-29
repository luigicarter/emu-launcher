//! First-class community port definitions (`Darner`, `larp-amd`, `MiniXS`):
//! their release endpoints, runtime requirements, setup subcommands,
//! environment variable names, and per-GPU support notes.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use crate::larp_nv_profile::SetResult;
use crate::port_release::{AssetMatcher, PackageKind, PortReleaseConfig, SourceEndpoint};
use crate::settings::GpuVendor;
use crate::vodka_release::RuntimesOutcome;

/// Supported community ports beyond upstream `larp` and `VODKA`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PortId {
    Darner,
    LarpAmd,
    MiniXs,
}

impl PortId {
    /// All extra ports in tab display order.
    pub const ALL: [PortId; 3] = [PortId::Darner, PortId::LarpAmd, PortId::MiniXs];

    /// Stable lowercase identifier used in folder names and settings keys.
    pub fn id(self) -> &'static str {
        match self {
            PortId::Darner => "darner",
            PortId::LarpAmd => "larp-amd",
            PortId::MiniXs => "minixs",
        }
    }

    /// Parses an identifier (case-insensitive) into a [`PortId`].
    pub fn from_id(id: &str) -> Option<PortId> {
        PortId::ALL
            .into_iter()
            .find(|port| port.id().eq_ignore_ascii_case(id.trim()))
    }
}

/// One optional or required setup subcommand offered by the port binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetupAction {
    pub label: &'static str,
    pub log_prefix: &'static str,
    pub args: &'static [&'static str],
    pub nvidia_only: bool,
    pub elevated: bool,
}

/// Declarative GPU vendor and Direct3D 12 feature requirements for a port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpuSupport {
    pub nvidia: bool,
    pub amd: bool,
    pub intel: bool,
    pub requires_sm66: bool,
    pub requires_mesh_shaders: bool,
}

/// Complete declarative metadata for one community port.
pub struct PortSpec {
    pub release: &'static PortReleaseConfig,
    pub gpu: GpuSupport,
    pub display_name: &'static str,
    pub tab_label: &'static str,
    pub log_folder: &'static str,
    pub about: &'static str,
    pub repo_url: &'static str,
    pub repo_label: &'static str,
    pub exe_rel_path: &'static str,
    pub data_dir_env: &'static str,
    pub cache_dir_env: &'static str,
    pub game_dir_env: &'static str,
    pub display_mode_env: &'static str,
    pub frame_rate_env: &'static str,
    pub log_level_env: &'static str,
    pub dlss_path_env: &'static str,
    pub streamline_dir_env: &'static str,
    pub fsr_path_env: &'static str,
    pub shader_replace_env: &'static str,
    pub mfg_unlocker_env: &'static str,
    pub requires_d3d12: bool,
    pub setup_actions: &'static [SetupAction],
}

// -- Darner -----------------------------------------------------------------

static DARNER_SOURCES: [SourceEndpoint; 2] = [
    SourceEndpoint {
        label: "GTA HUB",
        releases_url: "https://git.gtahub.st/api/v1/repos/TrustNo1/Darner/releases?limit=10",
        accept: "application/json",
        is_github: false,
    },
    SourceEndpoint {
        label: "GitHub",
        releases_url: "https://api.github.com/repos/tyr0nsur/Darner/releases?per_page=10",
        accept: "application/vnd.github+json",
        is_github: true,
    },
];

static DARNER_EXES: [&str; 1] = ["darner.exe"];

static DARNER_RELEASE: PortReleaseConfig = PortReleaseConfig {
    id: "darner",
    display_name: "Darner",
    sources: &DARNER_SOURCES,
    asset: AssetMatcher::Exact("darner.exe"),
    package: PackageKind::SingleExe {
        exe_name: "darner.exe",
    },
    allow_prereleases: false,
    allow_unverified: false,
    marker_name: ".emu-launcher-darner.toml",
    running_exe_names: &DARNER_EXES,
};

static DARNER_SETUP_ACTIONS: [SetupAction; 3] = [
    SetupAction {
        label: "Download NVIDIA DLSS",
        log_prefix: "darner-get-dlss",
        args: &["get-dlss"],
        nvidia_only: true,
        elevated: false,
    },
    SetupAction {
        label: "Download AMD FSR",
        log_prefix: "darner-get-fsr",
        args: &["get-fsr"],
        nvidia_only: false,
        elevated: false,
    },
    SetupAction {
        label: "Set NVIDIA Shader Heap (2048 MiB)",
        log_prefix: "darner-nv-profile",
        args: &["nv-profile", "--mb", "2048"],
        nvidia_only: true,
        elevated: true,
    },
];

static DARNER_SPEC: PortSpec = PortSpec {
    release: &DARNER_RELEASE,
    gpu: GpuSupport {
        nvidia: true,
        amd: true,
        intel: false,
        requires_sm66: true,
        requires_mesh_shaders: true,
    },
    display_name: "Darner",
    tab_label: "Darner",
    log_folder: "darner",
    about: "TrustNo1's high-speed Xbox Series compatibility runtime (single-file executable with bundled replacement shaders). Shares your game folder and saves.",
    repo_url: "https://git.gtahub.st/TrustNo1/Darner",
    repo_label: "git.gtahub.st/TrustNo1/Darner",
    exe_rel_path: "darner.exe",
    data_dir_env: "DARNER_DATA_DIR",
    cache_dir_env: "DARNER_CACHE_DIR",
    game_dir_env: "DARNER_GAME_DIR",
    display_mode_env: "DARNER_DISPLAY_MODE",
    frame_rate_env: "DARNER_FRAME_RATE",
    log_level_env: "DARNER_LOG",
    dlss_path_env: "DARNER_DLSS_PATH",
    streamline_dir_env: "DARNER_STREAMLINE_DIR",
    fsr_path_env: "DARNER_FSR_PATH",
    shader_replace_env: "DARNER_SHADER_REPLACE",
    mfg_unlocker_env: "DARNER_MFG_UNLOCKER",
    requires_d3d12: false,
    setup_actions: &DARNER_SETUP_ACTIONS,
};

// -- larp-amd ---------------------------------------------------------------

static LARP_AMD_SOURCES: [SourceEndpoint; 2] = [
    SourceEndpoint {
        label: "GTA HUB",
        releases_url: "https://git.gtahub.st/api/v1/repos/github/iceboerg00--larp-amd/releases?limit=10",
        accept: "application/json",
        is_github: false,
    },
    SourceEndpoint {
        label: "GitHub",
        releases_url: "https://api.github.com/repos/iceboerg00/larp-amd/releases?per_page=10",
        accept: "application/vnd.github+json",
        is_github: true,
    },
];

static LARP_AMD_EXES: [&str; 1] = ["larp.exe"];

static LARP_AMD_RELEASE: PortReleaseConfig = PortReleaseConfig {
    id: "larp-amd",
    display_name: "larp-amd",
    sources: &LARP_AMD_SOURCES,
    asset: AssetMatcher::PrefixSuffix {
        prefix: "larp-amd-",
        suffix: ".zip",
    },
    package: PackageKind::Zip {
        required_exe: "bin\\larp.exe",
    },
    allow_prereleases: false,
    // GitHub returns HTTP 451 and the GTA HUB mirror omits SHA-256 metadata.
    // Verified sources are still preferred first, and conflicts/mismatches are
    // still rejected.
    allow_unverified: true,
    marker_name: ".emu-launcher-larp-amd.toml",
    running_exe_names: &LARP_AMD_EXES,
};

static LARP_AMD_SETUP_ACTIONS: [SetupAction; 1] = [SetupAction {
    label: "Set NVIDIA Shader Heap (2048 MiB)",
    log_prefix: "larp-amd-nv-profile",
    args: &["nv-profile", "--mb", "2048"],
    nvidia_only: true,
    elevated: true,
}];

static LARP_AMD_SPEC: PortSpec = PortSpec {
    release: &LARP_AMD_RELEASE,
    gpu: GpuSupport {
        nvidia: true,
        amd: true,
        intel: true,
        requires_sm66: true,
        requires_mesh_shaders: true,
    },
    display_name: "larp-amd",
    tab_label: "larp-amd",
    log_folder: "larp-amd",
    about: "iceboerg00's AMD Radeon fork (RX 6000, RX 7000, RX 9000) with RDNA wave fixes, bundled runtimes, and NVIDIA/Intel compatibility. Shares your game folder and saves.",
    repo_url: "https://git.gtahub.st/github/iceboerg00--larp-amd",
    repo_label: "git.gtahub.st/github/iceboerg00--larp-amd",
    exe_rel_path: "bin\\larp.exe",
    data_dir_env: "LARP_DATA_DIR",
    cache_dir_env: "LARP_CACHE_DIR",
    game_dir_env: "LARP_GAME_DIR",
    display_mode_env: "LARP_DISPLAY_MODE",
    frame_rate_env: "LARP_FRAME_RATE",
    log_level_env: "LARP_LOG",
    dlss_path_env: "LARP_DLSS_PATH",
    streamline_dir_env: "LARP_STREAMLINE_DIR",
    fsr_path_env: "LARP_FSR_PATH",
    shader_replace_env: "LARP_SHADER_REPLACE",
    mfg_unlocker_env: "LARP_MFG_UNLOCKER",
    requires_d3d12: true,
    setup_actions: &LARP_AMD_SETUP_ACTIONS,
};

// -- MiniXS -----------------------------------------------------------------

static MINIXS_SOURCES: [SourceEndpoint; 2] = [
    SourceEndpoint {
        label: "GTA HUB",
        releases_url: "https://git.gtahub.st/api/v1/repos/github/Androtim--MiniVI/releases?limit=10",
        accept: "application/json",
        is_github: false,
    },
    SourceEndpoint {
        label: "GitHub",
        releases_url: "https://api.github.com/repos/Androtim/MiniXS/releases?per_page=10",
        accept: "application/vnd.github+json",
        is_github: true,
    },
];

static MINIXS_EXES: [&str; 1] = ["MiniXS.exe"];

static MINIXS_RELEASE: PortReleaseConfig = PortReleaseConfig {
    id: "minixs",
    display_name: "MiniXS",
    sources: &MINIXS_SOURCES,
    asset: AssetMatcher::Exact("MiniXS.exe"),
    package: PackageKind::SingleExe {
        exe_name: "MiniXS.exe",
    },
    allow_prereleases: true,
    allow_unverified: false,
    marker_name: ".emu-launcher-minixs.toml",
    running_exe_names: &MINIXS_EXES,
};

static MINIXS_SETUP_ACTIONS: [SetupAction; 4] = [
    SetupAction {
        label: "Download Direct3D 12 Runtime",
        log_prefix: "minixs-get-d3d12",
        args: &["get-d3d12"],
        nvidia_only: false,
        elevated: false,
    },
    SetupAction {
        label: "Download NVIDIA DLSS",
        log_prefix: "minixs-get-dlss",
        args: &["get-dlss"],
        nvidia_only: true,
        elevated: false,
    },
    SetupAction {
        label: "Download AMD FSR",
        log_prefix: "minixs-get-fsr",
        args: &["get-fsr"],
        nvidia_only: false,
        elevated: false,
    },
    SetupAction {
        label: "Set NVIDIA Shader Heap (2048 MiB)",
        log_prefix: "minixs-nv-profile",
        args: &["nv-profile", "--mb", "2048"],
        nvidia_only: true,
        elevated: true,
    },
];

static MINIXS_SPEC: PortSpec = PortSpec {
    release: &MINIXS_RELEASE,
    gpu: GpuSupport {
        nvidia: true,
        amd: true,
        intel: false,
        requires_sm66: true,
        requires_mesh_shaders: true,
    },
    display_name: "MiniXS",
    tab_label: "MiniXS",
    log_folder: "minixs",
    about: "Androtim's low-VRAM Xbox Series runtime tuned for 8-16 GB AMD Radeon and NVIDIA GeForce RTX cards with 86 embedded shaders. Shares your game folder and saves.",
    repo_url: "https://git.gtahub.st/github/Androtim--MiniVI",
    repo_label: "git.gtahub.st/github/Androtim--MiniVI",
    exe_rel_path: "MiniXS.exe",
    data_dir_env: "LARP_DATA_DIR",
    cache_dir_env: "LARP_CACHE_DIR",
    game_dir_env: "LARP_GAME_DIR",
    display_mode_env: "LARP_DISPLAY_MODE",
    frame_rate_env: "LARP_FRAME_RATE",
    log_level_env: "LARP_LOG",
    dlss_path_env: "LARP_DLSS_PATH",
    streamline_dir_env: "LARP_STREAMLINE_DIR",
    fsr_path_env: "LARP_FSR_PATH",
    shader_replace_env: "LARP_SHADER_REPLACE",
    mfg_unlocker_env: "LARP_MFG_UNLOCKER",
    requires_d3d12: true,
    setup_actions: &MINIXS_SETUP_ACTIONS,
};

/// Returns the static metadata for `port`.
pub fn spec(port: PortId) -> &'static PortSpec {
    match port {
        PortId::Darner => &DARNER_SPEC,
        PortId::LarpAmd => &LARP_AMD_SPEC,
        PortId::MiniXs => &MINIXS_SPEC,
    }
}

/// Directory holding the port's executable inside `home`.
pub fn exe_dir(port: PortId, home: &Path) -> PathBuf {
    let exe = home.join(spec(port).exe_rel_path);
    exe.parent().unwrap_or(home).to_path_buf()
}

/// Whether required runtime DLLs for `port` are present under `home`.
pub fn runtimes_ready(port: PortId, home: &Path) -> bool {
    if !spec(port).requires_d3d12 {
        return true;
    }
    exe_dir(port, home)
        .join("D3D12")
        .join("D3D12Core.dll")
        .is_file()
}

fn supported_vendor_list(gpu: GpuSupport) -> String {
    let mut parts = Vec::new();
    if gpu.nvidia {
        parts.push("NVIDIA GeForce RTX");
    }
    if gpu.amd {
        parts.push("AMD Radeon");
    }
    if gpu.intel {
        parts.push("Intel Arc");
    }
    match parts.as_slice() {
        [] => "supported".to_string(),
        [only] => (*only).to_string(),
        [a, b] => format!("{a} and {b}"),
        [a, b, c] => format!("{a}, {b}, and {c}"),
        _ => parts.join(", "),
    }
}

/// Evaluates declarative [`GpuSupport`] vendor + capability gates for a named port.
pub fn check_gpu_support(
    display_name: &str,
    gpu: GpuSupport,
    vendor: Option<GpuVendor>,
    sm66: bool,
    mesh_shaders: bool,
) -> Result<(), String> {
    let Some(vendor) = vendor else {
        return Err("No graphics card detected yet.".to_string());
    };
    let list = supported_vendor_list(gpu);
    match vendor {
        GpuVendor::Nvidia if !gpu.nvidia => {
            return Err(format!(
                "{display_name} runs on {list} cards only: NVIDIA cards are not supported."
            ));
        }
        GpuVendor::Amd if !gpu.amd => {
            return Err(format!(
                "{display_name} runs on {list} cards only: AMD Radeon cards are not supported."
            ));
        }
        GpuVendor::Intel if !gpu.intel => {
            return Err(format!(
                "{display_name} runs on {list} cards only: Intel Arc cards are not supported. Use larp's Intel Arc build."
            ));
        }
        GpuVendor::Other => {
            return Err(format!("{display_name} runs on {list} cards only."));
        }
        _ => {}
    }
    if (gpu.requires_sm66 && !sm66) || (gpu.requires_mesh_shaders && !mesh_shaders) {
        return Err(format!(
            "{display_name} requires Shader Model 6.6 and mesh shaders (NVIDIA GeForce RTX 2000+ or AMD Radeon RX 6000+); this GPU does not support them."
        ));
    }
    Ok(())
}

/// Whether `port` supports the active graphics adapter vendor and its SM 6.6 /
/// mesh-shader hardware capabilities.
pub fn supported_adapter(
    port: PortId,
    vendor: Option<GpuVendor>,
    sm66: bool,
    mesh_shaders: bool,
) -> Result<(), String> {
    let meta = spec(port);
    check_gpu_support(meta.display_name, meta.gpu, vendor, sm66, mesh_shaders)
}

/// Whether `port` supports the active graphics adapter vendor (assuming SM 6.6
/// and mesh-shader capability).
pub fn supported(port: PortId, vendor: Option<GpuVendor>) -> Result<(), String> {
    supported_adapter(port, vendor, true, true)
}

/// Advisory per-vendor note displayed on the port's page, if any.
pub fn vendor_note(port: PortId, vendor: Option<GpuVendor>) -> Option<&'static str> {
    match (port, vendor) {
        (PortId::Darner, Some(GpuVendor::Nvidia)) => Some(
            "Primary NVIDIA RTX port: run \"Set NVIDIA Shader Heap (2048 MiB)\" on 12 GB+ cards (or darner.exe nv-profile --mb 1024 on 8 GB cards) if you hit 0x887A0005.",
        ),
        (PortId::Darner, Some(GpuVendor::Amd)) => {
            Some("Darner supports AMD Radeon cards using FSR (use \"Download AMD FSR\" if needed).")
        }
        (PortId::LarpAmd, Some(GpuVendor::Amd)) => Some(
            "Tuned for AMD Radeon RX 6000 / RX 7000 / RX 9000 with RDNA wave & DXR stability fixes.",
        ),
        (PortId::LarpAmd, Some(GpuVendor::Nvidia)) => Some(
            "Works on NVIDIA cards too (primarily tuned for AMD Radeon); run \"Set NVIDIA Shader Heap (2048 MiB)\" if needed.",
        ),
        (PortId::LarpAmd, Some(GpuVendor::Intel)) => Some(
            "Intel Arc works here, though upstream larp also provides a dedicated Intel Arc build.",
        ),
        (PortId::MiniXs, Some(GpuVendor::Amd | GpuVendor::Nvidia)) => Some(
            "Optimized for 8-16 GB AMD Radeon & NVIDIA RTX cards; follows pre-release (-rc) builds and requires Agility SDK D3D12Core.dll.",
        ),
        _ => None,
    }
}

/// Runs a [`SetupAction`] for `port` installed at `home`, logging to the port's
/// logs folder under `<Documents>\emu-launcher\logs\<log_folder>`.
pub fn run_setup_action(
    port: PortId,
    home: &Path,
    action: &SetupAction,
) -> Receiver<RuntimesOutcome> {
    run_setup_action_in(
        port,
        home,
        crate::settings::logs_dir(spec(port).log_folder),
        action,
    )
}

/// [`run_setup_action`] with an explicit logs directory.
pub fn run_setup_action_in(
    port: PortId,
    home: &Path,
    logs_dir: PathBuf,
    action: &SetupAction,
) -> Receiver<RuntimesOutcome> {
    let exe = home.join(spec(port).exe_rel_path);
    let cwd = exe_dir(port, home);
    if !action.elevated {
        return crate::port_release::run_setup_command(
            &exe,
            action.args,
            &cwd,
            logs_dir,
            action.log_prefix,
        );
    }

    let (sender, receiver) = channel();
    let args: Vec<String> = action.args.iter().map(|s| (*s).to_string()).collect();
    let log_prefix = action.log_prefix.to_string();
    std::thread::spawn(move || {
        let outcome = run_elevated_logged(&exe, &args, &logs_dir, &log_prefix);
        let _ = sender.send(outcome);
    });
    receiver
}

fn run_elevated_logged(
    exe: &Path,
    args: &[String],
    logs_dir: &Path,
    log_prefix: &str,
) -> RuntimesOutcome {
    let log_made = crate::vodka_release::create_prefixed_log(logs_dir, log_prefix);
    let (log_path, mut file) = match log_made {
        Ok((path, file)) => (Some(path), Some(file)),
        Err(error) => (
            None,
            {
                let _ = error;
                None
            },
        ),
    };
    if let Some(f) = file.as_mut() {
        let _ = writeln!(f, "Elevated: {} {}", exe.display(), args.join(" "));
    }
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    match crate::larp_nv_profile::run_elevated_args(exe, &arg_refs) {
        Ok(code) => {
            if let Some(f) = file.as_mut() {
                let _ = writeln!(f, "Exit code: {code}");
            }
            RuntimesOutcome {
                log: log_path,
                exit_code: Some(code as i32),
                error: (code != 0).then(|| format!("Command exited with code {code}")),
            }
        }
        Err(SetResult::Declined) => {
            let msg = "Windows permission prompt was declined.".to_string();
            if let Some(f) = file.as_mut() {
                let _ = writeln!(f, "{msg}");
            }
            RuntimesOutcome {
                log: log_path,
                exit_code: None,
                error: Some(msg),
            }
        }
        Err(SetResult::Failed(reason)) => {
            if let Some(f) = file.as_mut() {
                let _ = writeln!(f, "Failed: {reason}");
            }
            RuntimesOutcome {
                log: log_path,
                exit_code: None,
                error: Some(reason),
            }
        }
        Err(SetResult::Done(_)) => RuntimesOutcome {
            log: log_path,
            exit_code: Some(0),
            error: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::port_release::pick_from;

    #[test]
    fn port_id_round_trips_and_metadata_is_well_formed() {
        assert_eq!(PortId::ALL.len(), 3);
        for port in PortId::ALL {
            assert_eq!(PortId::from_id(port.id()), Some(port));
            assert_eq!(
                PortId::from_id(&port.id().to_ascii_uppercase()),
                Some(port)
            );
            let meta = spec(port);
            assert!(!meta.display_name.is_empty());
            assert!(!meta.release.sources.is_empty());
            assert!(meta.repo_url.starts_with("https://"));
            for src in meta.release.sources {
                assert!(src.releases_url.starts_with("https://"));
                assert!(!src.accept.is_empty());
            }
        }
        assert_eq!(PortId::from_id("unknown"), None);
    }

    #[test]
    fn real_shaped_releases_resolve_strict_sha256_for_all_three_ports() {
        // 1. Darner Forgejo body `sha256 of darner.exe: <hex>`
        let darner_cfg = spec(PortId::Darner).release;
        let darner_hash = "689958981de7d5d15a6807651ea147c9c063bee49de99a92bed54b1c8d3b1ded";
        let darner_json = format!(
            r#"[{{
                "tag_name":"v2026.12.12.03",
                "draft":false,
                "prerelease":false,
                "published_at":"2026-12-12T18:36:25Z",
                "body":"Release notes.\n\nsha256 of darner.exe: {darner_hash}\n",
                "assets":[{{"name":"darner.exe","size":41252864,"browser_download_url":"https://git.gtahub.st/TrustNo1/Darner/releases/download/v2026.12.12.03/darner.exe"}}]
            }}]"#
        );
        let picked = pick_from(darner_cfg, darner_cfg.sources[0], &darner_json).expect("darner pick");
        let resolved = picked
            .complete(&|_, _| Err(crate::larp_release::ReleaseError::Io("should not fetch".into())))
            .expect("darner sha256");
        assert_eq!(resolved.tag, "v2026.12.12.03");
        assert_eq!(resolved.sha256, darner_hash);

        // 2. larp-amd GitHub asset digest
        let larp_amd_cfg = spec(PortId::LarpAmd).release;
        let larp_amd_hash = "6ac81aebfdd9c121ecc73f4a149df2395d6a1db676d141f9039269051c5b6556";
        let larp_amd_json = format!(
            r#"[{{
                "tag_name":"amd-4.7.1",
                "draft":false,
                "prerelease":false,
                "published_at":"2026-12-12T20:42:44Z",
                "assets":[{{"name":"larp-amd-4.7.1.zip","size":128633730,"digest":"sha256:{larp_amd_hash}","browser_download_url":"https://github.com/iceboerg00/larp-amd/releases/download/amd-4.7.1/larp-amd-4.7.1.zip"}}]
            }}]"#
        );
        let larp_amd_github = larp_amd_cfg
            .sources
            .iter()
            .copied()
            .find(|source| source.is_github)
            .expect("larp-amd github source");
        let picked = pick_from(larp_amd_cfg, larp_amd_github, &larp_amd_json).expect("larp-amd pick");
        let resolved = picked
            .complete(&|_, _| Err(crate::larp_release::ReleaseError::Io("should not fetch".into())))
            .expect("larp-amd digest");
        assert_eq!(resolved.tag, "amd-4.7.1");
        assert_eq!(resolved.asset_name, "larp-amd-4.7.1.zip");
        assert_eq!(resolved.sha256, larp_amd_hash);

        // 3. MiniXS prerelease opt-in + `.sha256` sidecar fallback when no digest field exists
        let minixs_cfg = spec(PortId::MiniXs).release;
        let minixs_hash = "42b399f1b3b750f776956f375f64f5d1d99ab0a41e10b0453905b479840d21f0";
        let minixs_json = r#"[{
            "tag_name":"v2.2.0-rc.2",
            "draft":false,
            "prerelease":true,
            "published_at":"2026-12-12T12:01:41Z",
            "assets":[
                {"name":"MiniXS.exe","size":35039232,"browser_download_url":"https://git.gtahub.st/github/Androtim--MiniVI/releases/download/v2.2.0-rc.2/MiniXS.exe"},
                {"name":"MiniXS.exe.sha256","size":78,"browser_download_url":"https://git.gtahub.st/github/Androtim--MiniVI/releases/download/v2.2.0-rc.2/MiniXS.exe.sha256"}
            ]
        }]"#;
        let minixs_gtahub = minixs_cfg
            .sources
            .iter()
            .copied()
            .find(|source| !source.is_github)
            .expect("minixs gtahub source");
        let picked = pick_from(minixs_cfg, minixs_gtahub, minixs_json).expect("minixs prerelease pick");
        let resolved = picked
            .complete(&|_, _| Ok(format!("{minixs_hash}  MiniXS.exe\n")))
            .expect("minixs sidecar");
        assert_eq!(resolved.tag, "v2.2.0-rc.2");
        assert_eq!(resolved.sha256, minixs_hash);
    }

    #[test]
    fn supported_vendors_and_notes_match_each_port() {
        assert_eq!(supported(PortId::Darner, Some(GpuVendor::Nvidia)), Ok(()));
        assert_eq!(supported(PortId::Darner, Some(GpuVendor::Amd)), Ok(()));
        assert!(supported(PortId::Darner, Some(GpuVendor::Intel)).is_err());
        assert!(supported(PortId::Darner, None).is_err());

        assert_eq!(supported(PortId::LarpAmd, Some(GpuVendor::Amd)), Ok(()));
        assert_eq!(supported(PortId::LarpAmd, Some(GpuVendor::Nvidia)), Ok(()));
        assert_eq!(supported(PortId::LarpAmd, Some(GpuVendor::Intel)), Ok(()));
        assert!(supported(PortId::LarpAmd, Some(GpuVendor::Other)).is_err());

        assert_eq!(supported(PortId::MiniXs, Some(GpuVendor::Amd)), Ok(()));
        assert_eq!(supported(PortId::MiniXs, Some(GpuVendor::Nvidia)), Ok(()));
        assert!(supported(PortId::MiniXs, Some(GpuVendor::Intel)).is_err());

        assert!(vendor_note(PortId::Darner, Some(GpuVendor::Nvidia)).is_some());
        assert!(vendor_note(PortId::Darner, Some(GpuVendor::Amd)).is_some());
        assert!(vendor_note(PortId::LarpAmd, Some(GpuVendor::Amd)).is_some());
        assert!(vendor_note(PortId::MiniXs, Some(GpuVendor::Amd)).is_some());
        assert!(vendor_note(PortId::MiniXs, None).is_none());
    }

    #[test]
    fn gpu_support_gates_vendors_and_sm66_mesh_shaders_declaratively() {
        let amd_only = GpuSupport {
            nvidia: false,
            amd: true,
            intel: false,
            requires_sm66: true,
            requires_mesh_shaders: true,
        };
        assert!(check_gpu_support("TestPort", amd_only, Some(GpuVendor::Nvidia), true, true).is_err());
        assert_eq!(
            check_gpu_support("TestPort", amd_only, Some(GpuVendor::Amd), true, true),
            Ok(())
        );
        assert!(check_gpu_support("TestPort", amd_only, Some(GpuVendor::Intel), true, true).is_err());

        let nvidia_only = GpuSupport {
            nvidia: true,
            amd: false,
            intel: false,
            requires_sm66: true,
            requires_mesh_shaders: true,
        };
        assert!(check_gpu_support("TestPort", nvidia_only, Some(GpuVendor::Amd), true, true).is_err());
        assert_eq!(
            check_gpu_support("TestPort", nvidia_only, Some(GpuVendor::Nvidia), true, true),
            Ok(())
        );

        // Pre-RDNA2 AMD (no mesh shaders) & GTX 10-series NVIDIA (no SM 6.6 or mesh shaders)
        for port in PortId::ALL {
            let no_mesh = supported_adapter(port, Some(GpuVendor::Amd), true, false);
            assert!(
                no_mesh
                    .as_ref()
                    .is_err_and(|m| m.contains("Shader Model 6.6 and mesh shaders")),
                "{port:?}: {no_mesh:?}"
            );
            let no_sm66 = supported_adapter(port, Some(GpuVendor::Nvidia), false, false);
            assert!(
                no_sm66
                    .as_ref()
                    .is_err_and(|m| m.contains("Shader Model 6.6 and mesh shaders")),
                "{port:?}: {no_sm66:?}"
            );
        }
    }

    #[test]
    fn runtimes_ready_checks_d3d12_only_for_ports_requiring_it() {
        let dir = tempfile::tempdir().expect("temp");
        // Darner works without D3D12\D3D12Core.dll
        assert!(runtimes_ready(PortId::Darner, dir.path()));

        // MiniXS expects D3D12\D3D12Core.dll beside MiniXS.exe (directly in home)
        assert!(!runtimes_ready(PortId::MiniXs, dir.path()));
        let minixs_d3d12 = dir.path().join("D3D12");
        std::fs::create_dir_all(&minixs_d3d12).expect("d3d12 dir");
        std::fs::write(minixs_d3d12.join("D3D12Core.dll"), b"MZ").expect("dll");
        assert!(runtimes_ready(PortId::MiniXs, dir.path()));

        // larp-amd expects bin\D3D12\D3D12Core.dll beside bin\larp.exe
        assert!(!runtimes_ready(PortId::LarpAmd, dir.path()));
        let larp_amd_d3d12 = dir.path().join("bin").join("D3D12");
        std::fs::create_dir_all(&larp_amd_d3d12).expect("bin d3d12 dir");
        std::fs::write(larp_amd_d3d12.join("D3D12Core.dll"), b"MZ").expect("dll");
        assert!(runtimes_ready(PortId::LarpAmd, dir.path()));
    }

    #[test]
    #[ignore = "live network check for VODKA, Darner, larp-amd, and MiniXS releases"]
    fn live_auto_update_checks_resolve_verified_sha256_for_all_ports() {
        let vodka = crate::vodka_release::check_latest().expect("vodka latest");
        assert!(!vodka.tag.is_empty());
        assert!(!vodka.zip_url.is_empty());
        assert_eq!(vodka.sha256.len(), 64);
        assert!(vodka.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
        println!(
            "LIVE VODKA: tag={} source={} url={} sha256={}...",
            vodka.tag,
            crate::vodka_release::SOURCE_LABEL,
            vodka.zip_url,
            &vodka.sha256[..16]
        );

        for port in PortId::ALL {
            let meta = spec(port);
            let latest =
                crate::port_release::check_latest(meta.release).expect(meta.display_name);
            assert!(!latest.tag.is_empty());
            assert!(!latest.download_url.is_empty());
            if !meta.release.allow_unverified || !latest.sha256.is_empty() {
                assert_eq!(latest.sha256.len(), 64);
                assert!(latest.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
            }
            let sha_display = if latest.sha256.is_empty() {
                "unverified".to_string()
            } else {
                format!("{}...", &latest.sha256[..16])
            };
            println!(
                "LIVE {}: tag={} source={} asset={} url={} sha256={sha_display}",
                meta.display_name,
                latest.tag,
                latest.source_label,
                latest.asset_name,
                latest.download_url,
            );
        }
    }
}
