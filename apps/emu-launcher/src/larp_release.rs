//! larp's official release zips: which one fits this PC, whether the
//! installed copy is current, and downloading, verifying and installing the
//! FULL package into larp's home. No UI here; the Setup tab and
//! `emu-launcher --setup-larp` both call [`run_setup`].
//!
//! Only the FULL zips are used (the UPDATE zips are partial, relative to the
//! previous release). A download is checked against the SHA-256 digest GitHub
//! lists for the asset; an asset without one is refused.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The list of larp's releases, newest first.
pub const RELEASES_URL: &str =
    "https://api.github.com/repos/gamingwithhomie/larp/releases?per_page=30";

/// The file the launcher writes in larp's home after an install.
pub const MARKER_NAME: &str = ".emu-launcher-install.toml";

/// Top-level entries of the package an update never replaces when the home
/// already has them (the user's own data and edits).
const KEPT_FILES: [&str; 2] = ["options.ini", "controls.ini"];

/// Top-level names that are the user's: never written from a package.
const NEVER_TOUCHED: [&str; 4] = ["cache", "data", "logs", "game-dir.txt"];

// ---------------------------------------------------------------------------
// Errors.

/// Why a check, download or install did not go through. The text is meant to
/// be shown to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReleaseError {
    /// The network call failed (no connection, timeout, TLS...).
    Network(String),
    /// GitHub is limiting requests.
    RateLimited(String),
    /// GitHub answered with another failing status.
    Http(u16),
    /// The answer was not the releases JSON.
    Parse(String),
    /// No release has a FULL package for this build.
    NoRelease(Flavor),
    /// The asset has no usable SHA-256 digest, so it cannot be verified.
    NoDigest(String),
    /// The download's SHA-256 is not the listed one.
    DigestMismatch { expected: String, got: String },
    /// A file or folder could not be read or written.
    Io(String),
    /// The user cancelled.
    Cancelled,
    /// larp.exe of this home is running.
    LarpRunning,
    /// The home is a larp source clone (it has `.larp-root`).
    SourceClone,
    /// The zip is unreadable or has an unsafe entry.
    BadZip(String),
    /// The zip has no `bin\larp.exe`.
    NoLarpExe,
}

impl std::fmt::Display for ReleaseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReleaseError::Network(why) => write!(f, "could not reach GitHub: {why}"),
            ReleaseError::RateLimited(why) => write!(f, "GitHub is limiting requests: {why}"),
            ReleaseError::Http(code) => write!(f, "GitHub answered with HTTP {code}"),
            ReleaseError::Parse(why) => write!(f, "unexpected answer from GitHub: {why}"),
            ReleaseError::NoRelease(flavor) => write!(
                f,
                "larp has no release with a full package for the {} build",
                flavor.label()
            ),
            ReleaseError::NoDigest(asset) => write!(
                f,
                "GitHub lists no SHA-256 for {asset}, so it cannot be verified; not installing it"
            ),
            ReleaseError::DigestMismatch { expected, got } => write!(
                f,
                "the download is not the expected file (SHA-256 {got}, expected {expected}); it was deleted"
            ),
            ReleaseError::Io(why) => write!(f, "{why}"),
            ReleaseError::Cancelled => write!(f, "cancelled"),
            ReleaseError::LarpRunning => {
                write!(f, "larp is running; close the game first")
            }
            ReleaseError::SourceClone => write!(
                f,
                "the install folder is a larp source clone; update it with Build from source, or pick another folder"
            ),
            ReleaseError::BadZip(why) => write!(f, "the package is not a usable zip: {why}"),
            ReleaseError::NoLarpExe => write!(f, "the package has no bin\\larp.exe"),
        }
    }
}

impl std::error::Error for ReleaseError {}

fn io_error(what: &str, error: std::io::Error) -> ReleaseError {
    ReleaseError::Io(format!("{what}: {error}"))
}

// ---------------------------------------------------------------------------
// Builds and releases.

/// Which of larp's builds: the AMD one or the standard one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Flavor {
    Amd,
    Standard,
}

impl Flavor {
    pub fn label(self) -> &'static str {
        match self {
            Flavor::Amd => "AMD",
            Flavor::Standard => "standard",
        }
    }

    /// Whether `name` is this build's FULL package: the AMD one ends with
    /// `-windows-amd-full.zip`; the standard one with `-windows-nvidia-full.zip`
    /// (older releases) or `-windows-full.zip` (v1.2.0 on: one release for all
    /// cards, the plain Windows package is the standard build). Any case. Never
    /// the other build's, nor Linux's, nor an UPDATE zip.
    fn is_full_asset(self, name: &str) -> bool {
        let name = name.to_lowercase();
        match self {
            Flavor::Amd => name.ends_with("-windows-amd-full.zip"),
            Flavor::Standard => {
                name.ends_with("-windows-nvidia-full.zip") || name.ends_with("-windows-full.zip")
            }
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawAsset {
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawRelease {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    html_url: String,
    /// The release notes.
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<RawAsset>,
}

/// What a release's notes say about larp's shader and pipeline cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShaderCache {
    /// Everything recompiles on the first launch.
    Full,
    /// A few shaders rebuild.
    Partial,
    /// Nothing recompiles.
    None,
}

/// A release of a build, with what its notes say about the shader cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseNote {
    pub tag: String,
    /// `None`: the notes do not say (or have no such line).
    pub shader: Option<ShaderCache>,
}

/// What release notes say about the shader cache, from a line such as
/// `Shader/pipeline cache (from v1.1.7-amd): FULL`, `**Shader Cache Impact vs
/// v1.1.12-amd: NONE.**`, `Shader Cache Impact: FULL once on first launch` or
/// `## Shader Cache Compatibility: **NONE** (...)`: a line naming the shader
/// (or shader/pipeline) cache, then "impact", "compatibility" or a
/// parenthesis, then a colon; the first word after the colon (marks, quotes
/// and spaces ignored) is FULL, PARTIAL or NONE. Any case. A line whose first
/// word is something else (an NVIDIA/AMD split, say) says nothing.
pub fn parse_shader_cache(body: &str) -> Option<ShaderCache> {
    for line in body.lines() {
        let line: String = line.replace(['*', '`', '>', '#', '_'], "").to_lowercase();
        let Some((at, len)) = ["shader/pipeline cache", "shader cache"]
            .iter()
            .find_map(|key| line.find(key).map(|at| (at, key.len())))
        else {
            continue;
        };
        let mut rest = line[at + len..].trim_start();
        if rest.starts_with('(') {
            // The parenthesis (what it is measured against) is skipped.
            let Some(close) = rest.find(')') else {
                continue;
            };
            rest = &rest[close + 1..];
        } else if !(rest.starts_with("impact") || rest.starts_with("compatibility")) {
            continue;
        }
        let Some((_, value)) = rest.split_once(':') else {
            continue;
        };
        let word: String = value
            .trim_start_matches(|c: char| !c.is_ascii_alphabetic())
            .chars()
            .take_while(|c| c.is_ascii_alphabetic())
            .collect();
        match word.as_str() {
            "full" => return Some(ShaderCache::Full),
            "partial" => return Some(ShaderCache::Partial),
            "none" => return Some(ShaderCache::None),
            _ => {}
        }
    }
    None
}

/// The pop-up's shader line for an update from `installed_tag`: from the notes
/// of every release of the build newer than it. Any FULL: everything
/// recompiles; else any PARTIAL: a few shaders; else when every one says NONE:
/// no recompile; when a release does not say (and none says FULL or PARTIAL):
/// no line.
pub fn shader_line(history: &[ReleaseNote], installed_tag: &str) -> Option<&'static str> {
    let newer: Vec<&ReleaseNote> = history
        .iter()
        .filter(|note| compare_versions(&note.tag, installed_tag) == std::cmp::Ordering::Greater)
        .collect();
    if newer.is_empty() {
        return None;
    }
    if newer.iter().any(|n| n.shader == Some(ShaderCache::Full)) {
        Some("First launch after updating recompiles all shaders (a few minutes)")
    } else if newer.iter().any(|n| n.shader == Some(ShaderCache::Partial)) {
        Some("A few shaders rebuild on the first launch")
    } else if newer.iter().all(|n| n.shader == Some(ShaderCache::None)) {
        Some("No shader recompile")
    } else {
        None
    }
}

/// A release's FULL package for one build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag: String,
    pub name: String,
    pub flavor: Flavor,
    pub prerelease: bool,
    /// `published_at` as GitHub gives it (`2026-12-05T10:11:12Z`).
    pub published_at: String,
    /// The release's page.
    pub html_url: String,
    pub asset_name: String,
    pub size: u64,
    pub url: String,
    /// The lower-case SHA-256 of the asset, from GitHub's digest.
    pub sha256: String,
    /// Every release of this build (newest first, this one included) with
    /// what its notes say about the shader cache.
    pub history: Vec<ReleaseNote>,
}

impl ReleaseInfo {
    /// The date part of `published_at`.
    pub fn date(&self) -> &str {
        self.published_at.split('T').next().unwrap_or("")
    }

    /// The size in megabytes, for a button label.
    pub fn size_mb(&self) -> u64 {
        self.size.div_ceil(1_000_000)
    }
}

/// A digest as GitHub writes it, `sha256:<64 hex>`, as lower-case hex.
pub(crate) fn parse_digest(digest: &str) -> Option<String> {
    let hex = digest.trim().strip_prefix("sha256:")?;
    (hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit())).then(|| hex.to_lowercase())
}

/// Picks the release for `flavor` from the releases JSON (newest first): for
/// the AMD build the newest non-draft release with a `*-windows-amd-FULL.zip`
/// asset (a prerelease is fine); for the standard build the newest non-draft,
/// non-prerelease one with a `*-windows-nvidia-FULL.zip` or (v1.2.0 on)
/// `*-windows-FULL.zip` ([`Flavor::is_full_asset`]). An asset without a
/// SHA-256 digest is refused.
pub fn pick_release(json: &str, flavor: Flavor) -> Result<ReleaseInfo, ReleaseError> {
    let releases: Vec<RawRelease> =
        serde_json::from_str(json).map_err(|error| ReleaseError::Parse(error.to_string()))?;
    let history: Vec<ReleaseNote> = releases
        .iter()
        .filter(|release| {
            !(release.draft || (flavor == Flavor::Standard && release.prerelease))
                && release
                    .assets
                    .iter()
                    .any(|asset| flavor.is_full_asset(&asset.name))
        })
        .map(|release| ReleaseNote {
            tag: release.tag_name.clone(),
            shader: release.body.as_deref().and_then(parse_shader_cache),
        })
        .collect();
    for release in releases {
        if release.draft || (flavor == Flavor::Standard && release.prerelease) {
            continue;
        }
        let Some(asset) = release
            .assets
            .iter()
            .find(|asset| flavor.is_full_asset(&asset.name))
        else {
            continue;
        };
        let sha256 = asset
            .digest
            .as_deref()
            .and_then(parse_digest)
            .ok_or_else(|| ReleaseError::NoDigest(asset.name.clone()))?;
        return Ok(ReleaseInfo {
            name: release
                .name
                .clone()
                .unwrap_or_else(|| release.tag_name.clone()),
            tag: release.tag_name.clone(),
            flavor,
            prerelease: release.prerelease,
            published_at: release.published_at.clone().unwrap_or_default(),
            html_url: release.html_url.clone(),
            asset_name: asset.name.clone(),
            size: asset.size,
            url: asset.browser_download_url.clone(),
            sha256,
            history,
        });
    }
    Err(ReleaseError::NoRelease(flavor))
}

// ---------------------------------------------------------------------------
// HTTP.

/// `emu-launcher/<version>`: all a request says about the sender.
pub fn user_agent() -> String {
    format!("emu-launcher/{}", env!("CARGO_PKG_VERSION"))
}

pub(crate) fn agent(global_timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(global_timeout))
        .http_status_as_error(false)
        .build()
        .into()
}

/// A readable message for a failing HTTP status.
pub(crate) fn status_error(code: u16, reset: Option<&str>) -> ReleaseError {
    match code {
        403 | 429 => ReleaseError::RateLimited(match reset.and_then(|r| r.parse::<u64>().ok()) {
            Some(at) => {
                let wait = at.saturating_sub(crate::larp_update::unix_now());
                format!("try again in about {} min", wait.div_ceil(60).max(1))
            }
            None => "try again in a while".to_string(),
        }),
        other => ReleaseError::Http(other),
    }
}

/// Downloads the releases JSON (unauthenticated).
pub fn fetch_releases_json() -> Result<String, ReleaseError> {
    let agent = agent(Duration::from_secs(30));
    let mut response = agent
        .get(RELEASES_URL)
        .header("User-Agent", user_agent())
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|error| ReleaseError::Network(error.to_string()))?;
    let code = response.status().as_u16();
    if code != 200 {
        let reset = response
            .headers()
            .get("x-ratelimit-reset")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        return Err(status_error(code, reset.as_deref()));
    }
    response
        .body_mut()
        .read_to_string()
        .map_err(|error| ReleaseError::Network(error.to_string()))
}

/// The newest release of `flavor` GitHub lists now.
pub fn check_latest(flavor: Flavor) -> Result<ReleaseInfo, ReleaseError> {
    pick_release(&fetch_releases_json()?, flavor)
}

// ---------------------------------------------------------------------------
// What is installed.

/// What the launcher knows of an installed larp.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    pub tag: String,
    pub build: Flavor,
    #[serde(default)]
    pub asset: String,
    #[serde(default)]
    pub sha256: String,
    /// Unix seconds; 0 when it comes from BUILD.txt.
    #[serde(default)]
    pub installed_at: u64,
}

/// The tag and build of a package's BUILD.txt first line
/// (`larp v1.1.2-amd [AMD] - amd-test 3b2e99f ...`): the tag is the word after
/// `larp`; the build is AMD when the tag contains `-amd` (`v1.1.12-amd`,
/// `v1.1.12-amd.2`), or the line has `[AMD]`, the word `AMD` (`LARP v1.2.0 (FULL
/// — Windows AMD (amd-test))`) or `amd-test`; anything else is the standard
/// build.
pub fn parse_build_txt(text: &str) -> Option<(String, Flavor)> {
    let line = text.lines().next()?.trim();
    let mut words = line.split_whitespace();
    if !words.next()?.eq_ignore_ascii_case("larp") {
        return None;
    }
    let tag = words.next()?.to_string();
    let amd = tag.to_lowercase().contains("-amd")
        || line.contains("[AMD]")
        || line
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| word == "AMD")
        || line.to_lowercase().contains("amd-test");
    Some((tag, if amd { Flavor::Amd } else { Flavor::Standard }))
}

/// The installed larp of a home: the launcher's marker, else the package's
/// BUILD.txt. `None` when neither says.
pub fn read_installed(home: &Path) -> Option<Installed> {
    if let Ok(text) = std::fs::read_to_string(home.join(MARKER_NAME))
        && let Ok(installed) = toml::from_str::<Installed>(&text)
    {
        return Some(installed);
    }
    let text = std::fs::read_to_string(home.join("BUILD.txt")).ok()?;
    let (tag, build) = parse_build_txt(&text)?;
    Some(Installed {
        tag,
        build,
        asset: String::new(),
        sha256: String::new(),
        installed_at: 0,
    })
}

/// Writes the marker into a home.
pub fn write_marker(home: &Path, installed: &Installed) -> Result<(), ReleaseError> {
    let text = toml::to_string(installed).map_err(|e| ReleaseError::Io(e.to_string()))?;
    std::fs::write(home.join(MARKER_NAME), text)
        .map_err(|e| io_error("writing the install marker", e))
}

/// The root of a package install when `exe` is its `bin\larp.exe`: the exe's
/// folder is named `bin` and its parent has BUILD.txt or the launcher's
/// marker. `None` for a source build or any other larp.exe.
pub fn package_root(exe: &Path) -> Option<PathBuf> {
    let bin = exe.parent()?;
    if !bin
        .file_name()?
        .to_string_lossy()
        .eq_ignore_ascii_case("bin")
    {
        return None;
    }
    let root = bin.parent()?;
    (root.join("BUILD.txt").is_file() || root.join(MARKER_NAME).is_file())
        .then(|| root.to_path_buf())
}

/// The numbers of a tag: the leading dotted number, then the numbers that
/// follow a later separator (a hotfix). `v1.1.2-amd` is `[1, 1, 2]`,
/// `v1.1.12-amd.2` is `[1, 1, 12, 2]` (a hotfix of `v1.1.12-amd`, which is
/// `[1, 1, 12]`, the same as `v1.1.12`).
pub fn version_key(tag: &str) -> Vec<u64> {
    let tag = tag.trim().trim_start_matches(['v', 'V']);
    let lead_len = tag
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(tag.len());
    let (lead, rest) = tag.split_at(lead_len);
    let mut key: Vec<u64> = lead
        .split('.')
        .filter_map(|part| part.parse().ok())
        .collect();
    // The hotfix numbers: digit runs after a separator in what follows.
    let mut previous = ' ';
    let mut digits = String::new();
    for c in rest.chars().chain(Some(' ')) {
        if c.is_ascii_digit() {
            if digits.is_empty() && previous.is_ascii_alphanumeric() {
                // Part of a word (`amd64`, `rc1`): not a separator-led number.
                digits.push('x');
            }
            if !digits.starts_with('x') {
                digits.push(c);
            }
        } else {
            if !digits.is_empty() && !digits.starts_with('x') {
                key.extend(digits.parse::<u64>().ok());
            }
            digits.clear();
        }
        previous = c;
    }
    key
}

/// Compares two tags by their numbers (missing numbers count as 0).
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let (a, b) = (version_key(a), version_key(b));
    let len = a.len().max(b.len());
    for i in 0..len {
        let (x, y) = (
            a.get(i).copied().unwrap_or(0),
            b.get(i).copied().unwrap_or(0),
        );
        if x != y {
            return x.cmp(&y);
        }
    }
    std::cmp::Ordering::Equal
}

/// What to do about the installed larp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Install,
    Update,
    /// Installed, but of the other build.
    Switch,
    UpToDate,
}

/// Decides: nothing installed is an install; the other build is a switch; an
/// older tag is an update; else up to date.
pub fn decide(installed: Option<&Installed>, latest: &ReleaseInfo, chosen: Flavor) -> Action {
    let Some(installed) = installed else {
        return Action::Install;
    };
    if installed.build != chosen {
        return Action::Switch;
    }
    if compare_versions(&installed.tag, &latest.tag) == std::cmp::Ordering::Less {
        Action::Update
    } else {
        Action::UpToDate
    }
}

/// What the installed package brings, read from its `bin\` folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Included {
    pub fsr_upscaling: bool,
    pub fsr_frame_generation: bool,
    pub dlss_upscaling: bool,
    pub dlss_frame_generation: bool,
    pub d3d12_runtime: bool,
    pub shaders: bool,
}

/// Looks in a larp.exe's folder for what the package brings.
pub fn included_in(bin: &Path) -> Included {
    let has = |relative: &str| bin.join(relative).is_file();
    Included {
        fsr_upscaling: has("fsr/amd_fidelityfx_loader_dx12.dll")
            && has("fsr/amd_fidelityfx_upscaler_dx12.dll"),
        fsr_frame_generation: has("fsr/amd_fidelityfx_loader_dx12.dll")
            && has("fsr/amd_fidelityfx_framegeneration_dx12.dll"),
        dlss_upscaling: has("dlss/nvngx_dlss.dll"),
        dlss_frame_generation: has("dlss/nvngx_dlssg.dll"),
        d3d12_runtime: has("D3D12/D3D12Core.dll"),
        shaders: bin.join("shader-replace").is_dir(),
    }
}

// ---------------------------------------------------------------------------
// Progress.

/// The step a setup is at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Idle,
    Checking,
    Downloading,
    Verifying,
    Unpacking,
    Done,
}

impl Stage {
    fn from_u8(value: u8) -> Stage {
        match value {
            1 => Stage::Checking,
            2 => Stage::Downloading,
            3 => Stage::Verifying,
            4 => Stage::Unpacking,
            5 => Stage::Done,
            _ => Stage::Idle,
        }
    }
}

/// Shared progress of a setup, written by the worker and read by the window.
#[derive(Debug, Default)]
pub struct Progress {
    stage: AtomicU8,
    done: AtomicU64,
    total: AtomicU64,
    cancel: AtomicBool,
}

impl Progress {
    pub fn set_stage(&self, stage: Stage) {
        self.stage.store(stage as u8, Ordering::SeqCst);
        self.done.store(0, Ordering::SeqCst);
        self.total.store(0, Ordering::SeqCst);
    }

    pub fn stage(&self) -> Stage {
        Stage::from_u8(self.stage.load(Ordering::SeqCst))
    }

    pub fn set_total(&self, total: u64) {
        self.total.store(total, Ordering::SeqCst);
    }

    pub fn add_done(&self, bytes: u64) {
        self.done.fetch_add(bytes, Ordering::SeqCst);
    }

    /// `(done, total)` of the current stage.
    pub fn counts(&self) -> (u64, u64) {
        (
            self.done.load(Ordering::SeqCst),
            self.total.load(Ordering::SeqCst),
        )
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
}

// ---------------------------------------------------------------------------
// Download and verify.

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The lower-case SHA-256 of a file.
pub fn sha256_file(path: &Path) -> Result<String, ReleaseError> {
    let mut file = std::fs::File::open(path).map_err(|e| io_error("opening the download", e))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|e| io_error("reading the download", e))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

/// Streams `reader` into `<dest>.part`, hashing as it goes (progress counts
/// bytes against `total`), then checks the SHA-256 against `expected`: a
/// mismatch deletes the `.part` and fails; a cancel deletes it and fails; a
/// match renames it to `dest`.
pub fn stream_to_file(
    reader: &mut dyn Read,
    total: u64,
    dest: &Path,
    expected: &str,
    progress: &Progress,
) -> Result<(), ReleaseError> {
    let mut part = dest.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir).map_err(|e| io_error("making the downloads folder", e))?;
    }
    progress.set_stage(Stage::Downloading);
    progress.set_total(total);
    let result = (|| {
        let mut file =
            std::fs::File::create(&part).map_err(|e| io_error("creating the download", e))?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            if progress.is_cancelled() {
                return Err(ReleaseError::Cancelled);
            }
            let read = reader
                .read(&mut buffer)
                .map_err(|e| ReleaseError::Network(e.to_string()))?;
            if read == 0 {
                break;
            }
            file.write_all(&buffer[..read])
                .map_err(|e| io_error("writing the download", e))?;
            hasher.update(&buffer[..read]);
            progress.add_done(read as u64);
        }
        file.sync_all()
            .map_err(|e| io_error("writing the download", e))?;
        progress.set_stage(Stage::Verifying);
        let got = hex(&hasher.finalize());
        if !got.eq_ignore_ascii_case(expected) {
            return Err(ReleaseError::DigestMismatch {
                expected: expected.to_lowercase(),
                got,
            });
        }
        Ok(())
    })();
    match result {
        Ok(()) => {
            let _ = std::fs::remove_file(dest);
            std::fs::rename(&part, dest).map_err(|e| io_error("finishing the download", e))
        }
        Err(error) => {
            let _ = std::fs::remove_file(&part);
            Err(error)
        }
    }
}

/// Downloads a release's package into `downloads` (reusing a zip that is
/// already there and matches its digest) and returns its path.
pub fn download(
    info: &ReleaseInfo,
    downloads: &Path,
    progress: &Progress,
) -> Result<PathBuf, ReleaseError> {
    let dest = downloads.join(&info.asset_name);
    if dest.is_file() && sha256_file(&dest).is_ok_and(|got| got == info.sha256) {
        return Ok(dest);
    }
    let agent = agent(Duration::from_secs(60 * 60));
    let mut response = agent
        .get(&info.url)
        .header("User-Agent", user_agent())
        .call()
        .map_err(|error| ReleaseError::Network(error.to_string()))?;
    let code = response.status().as_u16();
    if code != 200 {
        return Err(status_error(code, None));
    }
    let total = response
        .headers()
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
        .unwrap_or(info.size);
    let mut reader = response.body_mut().as_reader();
    stream_to_file(&mut reader, total, &dest, &info.sha256, progress)?;
    Ok(dest)
}

// ---------------------------------------------------------------------------
// Install.

/// What an install did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InstallReport {
    /// Files written into the home.
    pub files: usize,
    /// Top-level files that were kept as the user had them.
    pub kept: Vec<String>,
}

/// The entry's path inside the package: the zip's own `enclosed_name` (which
/// refuses absolute and `..` paths) minus a leading `Larp` folder, any case.
fn package_path(name: Option<PathBuf>, raw: &str) -> Result<Option<PathBuf>, ReleaseError> {
    let unsafe_path = || ReleaseError::BadZip(format!("unsafe path {raw:?}"));
    // Our own check of the name as written, besides the zip crate's: no `..`
    // part, no absolute path, no drive letter, whichever slash it uses.
    let slashed = raw.replace('\\', "/");
    if slashed.starts_with('/')
        || slashed
            .split('/')
            .any(|part| part == ".." || part.contains(':'))
    {
        return Err(unsafe_path());
    }
    let path = name.ok_or_else(unsafe_path)?;
    let mut parts = path.components().peekable();
    if let Some(first) = parts.peek()
        && first
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case("larp")
    {
        parts.next();
    }
    let rest: PathBuf = parts.collect();
    Ok((!rest.as_os_str().is_empty()).then_some(rest))
}

/// Unpacks the zip into `staging` (made empty first), stripping `Larp/`.
fn unpack(zip_path: &Path, staging: &Path, progress: &Progress) -> Result<usize, ReleaseError> {
    let file = std::fs::File::open(zip_path).map_err(|e| io_error("opening the package", e))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| ReleaseError::BadZip(e.to_string()))?;
    progress.set_stage(Stage::Unpacking);
    progress.set_total(archive.len() as u64);
    let mut files = 0;
    for index in 0..archive.len() {
        if progress.is_cancelled() {
            return Err(ReleaseError::Cancelled);
        }
        let mut entry = archive
            .by_index(index)
            .map_err(|e| ReleaseError::BadZip(e.to_string()))?;
        let raw = entry
            .name()
            .map(|name| name.into_owned())
            .unwrap_or_else(|_| "<unreadable name>".to_string());
        let Some(relative) = package_path(entry.enclosed_name(), &raw)? else {
            progress.add_done(1);
            continue;
        };
        let target = staging.join(&relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(|e| io_error("unpacking", e))?;
        } else {
            if let Some(dir) = target.parent() {
                std::fs::create_dir_all(dir).map_err(|e| io_error("unpacking", e))?;
            }
            let mut out = std::fs::File::create(&target).map_err(|e| io_error("unpacking", e))?;
            std::io::copy(&mut entry, &mut out).map_err(|e| io_error("unpacking", e))?;
            files += 1;
        }
        progress.add_done(1);
    }
    Ok(files)
}

fn copy_dir_all(from: &Path, to: &Path) -> std::io::Result<usize> {
    std::fs::create_dir_all(to)?;
    let mut copied = 0;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copied += copy_dir_all(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
            copied += 1;
        }
    }
    Ok(copied)
}

/// Installs a FULL package zip into `home`:
///
/// - refuses while a larp.exe of this home runs (`running_images`: the
///   running `larp.exe` image paths) and when the home is a source clone;
/// - unpacks into `<home>\.staging` (the `Larp/` folder of the zip stripped;
///   entries with an absolute or `..` path fail the install), and needs a
///   `bin\larp.exe` in it;
/// - replaces `<home>\bin` wholesale (the old one is kept as `.old-bin` until
///   the new one is in place, and put back if the swap fails), so files
///   removed upstream disappear;
/// - copies the other top-level files over, but keeps an existing
///   `options.ini` and `controls.ini` and never touches `cache`, `data`,
///   `logs` or `game-dir.txt`;
/// - writes the marker (`installed`).
///
/// A failure before the swap leaves the home as it was.
pub fn install_zip(
    zip_path: &Path,
    home: &Path,
    installed: &Installed,
    running_images: &[PathBuf],
    progress: &Progress,
) -> Result<InstallReport, ReleaseError> {
    if home.join(".larp-root").is_file() {
        return Err(ReleaseError::SourceClone);
    }
    let own_exe = home.join("bin").join("larp.exe");
    if crate::settings::larp_ini::larp_busy(false, Some(&own_exe), running_images) {
        return Err(ReleaseError::LarpRunning);
    }
    std::fs::create_dir_all(home).map_err(|e| io_error("making the install folder", e))?;
    let staging = home.join(".staging");
    let old_bin = home.join(".old-bin");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| io_error("making the staging folder", e))?;
    let unpacked = unpack(zip_path, &staging, progress).and_then(|files| {
        if staging.join("bin").join("larp.exe").is_file() {
            Ok(files)
        } else {
            Err(ReleaseError::NoLarpExe)
        }
    });
    let files = match unpacked {
        Ok(files) => files,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(error);
        }
    };

    // The swap of bin\.
    let bin = home.join("bin");
    let _ = std::fs::remove_dir_all(&old_bin);
    let had_bin = bin.exists();
    if had_bin && let Err(error) = std::fs::rename(&bin, &old_bin) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(io_error("moving the old bin folder aside", error));
    }
    if let Err(error) = std::fs::rename(staging.join("bin"), &bin) {
        if had_bin {
            let _ = std::fs::rename(&old_bin, &bin);
        }
        let _ = std::fs::remove_dir_all(&staging);
        return Err(io_error("putting the new bin folder in place", error));
    }

    // The other top-level entries.
    let mut report = InstallReport {
        files,
        ..Default::default()
    };
    let entries = std::fs::read_dir(&staging).map_err(|e| io_error("reading the package", e))?;
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name().to_string_lossy().into_owned();
        let lower = name.to_lowercase();
        if NEVER_TOUCHED.contains(&lower.as_str()) || lower == "bin" {
            continue;
        }
        let target = home.join(&name);
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if !is_dir && KEPT_FILES.contains(&lower.as_str()) && target.exists() {
            report.kept.push(name);
            continue;
        }
        if is_dir {
            copy_dir_all(&entry.path(), &target).map_err(|e| io_error("copying a folder", e))?;
        } else {
            std::fs::copy(entry.path(), &target).map_err(|e| io_error("copying a file", e))?;
        }
    }
    let _ = std::fs::remove_dir_all(&old_bin);
    let _ = std::fs::remove_dir_all(&staging);
    write_marker(home, installed)?;
    Ok(report)
}

// ---------------------------------------------------------------------------
// The whole setup.

/// What one setup run is asked to do.
#[derive(Debug, Clone)]
pub struct SetupRequest {
    /// larp's home.
    pub home: PathBuf,
    pub flavor: Flavor,
    /// Where the zip is downloaded (`<base>\downloads`).
    pub downloads: PathBuf,
}

/// How a setup ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    UpToDate {
        tag: String,
    },
    Installed {
        tag: String,
        report: InstallReport,
    },
    Updated {
        from: String,
        tag: String,
        report: InstallReport,
    },
    Switched {
        from: String,
        tag: String,
        report: InstallReport,
    },
}

impl Outcome {
    /// One line for a log or the tab.
    pub fn summary(&self) -> String {
        match self {
            Outcome::UpToDate { tag } => format!("larp {tag} is up to date"),
            Outcome::Installed { tag, report } => {
                format!("larp {tag} installed ({} files)", report.files)
            }
            Outcome::Updated { from, tag, report } => {
                format!("larp updated from {from} to {tag} ({} files)", report.files)
            }
            Outcome::Switched { from, tag, report } => {
                format!(
                    "larp switched from {from} to {tag} ({} files)",
                    report.files
                )
            }
        }
    }
}

/// Checks, and installs, updates or switches when needed:
/// `releases_json` is the releases list (`None`: fetch it now). A
/// `running_images` supplier tells which larp.exe processes run. Steps are
/// told to `log`.
pub fn run_setup(
    request: &SetupRequest,
    releases_json: Option<String>,
    running_images: &dyn Fn() -> Vec<PathBuf>,
    progress: &Progress,
    log: &mut dyn FnMut(&str),
) -> Result<Outcome, ReleaseError> {
    progress.set_stage(Stage::Checking);
    let json = match releases_json {
        Some(json) => json,
        None => {
            log("asking GitHub for larp's releases");
            fetch_releases_json()?
        }
    };
    let latest = pick_release(&json, request.flavor)?;
    log(&format!(
        "latest {} build: {} ({})",
        request.flavor.label(),
        latest.tag,
        latest.asset_name
    ));
    let installed = read_installed(&request.home);
    let action = decide(installed.as_ref(), &latest, request.flavor);
    let from = installed
        .as_ref()
        .map(|i| i.tag.clone())
        .unwrap_or_default();
    if action == Action::UpToDate {
        progress.set_stage(Stage::Done);
        return Ok(Outcome::UpToDate { tag: latest.tag });
    }
    if progress.is_cancelled() {
        return Err(ReleaseError::Cancelled);
    }
    log(&format!(
        "downloading {} ({} MB) to {}",
        latest.asset_name,
        latest.size_mb(),
        request.downloads.display()
    ));
    let zip = download(&latest, &request.downloads, progress)?;
    log("verified: the SHA-256 is the one GitHub lists");
    let marker = Installed {
        tag: latest.tag.clone(),
        build: request.flavor,
        asset: latest.asset_name.clone(),
        sha256: latest.sha256.clone(),
        installed_at: crate::larp_update::unix_now(),
    };
    log(&format!("unpacking into {}", request.home.display()));
    let report = install_zip(&zip, &request.home, &marker, &running_images(), progress)?;
    let _ = std::fs::remove_file(&zip);
    progress.set_stage(Stage::Done);
    let tag = latest.tag;
    // The Flags page lists larp's own switches for this release; failing to
    // save that list changes nothing about the install.
    crate::larp_flags::refresh_saved_doc(&request.home, &tag, log);
    Ok(match action {
        Action::Update => Outcome::Updated { from, tag, report },
        Action::Switch => Outcome::Switched { from, tag, report },
        _ => Outcome::Installed { tag, report },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use zip::write::SimpleFileOptions;

    /// A releases list shaped like GitHub's answer (newest first): a draft,
    /// an AMD prerelease, the standard release, an older pair, and releases
    /// with only an UPDATE zip or no digest.
    fn releases_json() -> String {
        let asset = |name: &str, digest: Option<&str>| {
            let digest = digest.map_or("null".to_string(), |d| format!("\"{d}\""));
            format!(
                r#"{{"name":"{name}","size":121000000,"browser_download_url":"https://example.invalid/{name}","digest":{digest}}}"#
            )
        };
        let d = |c: char| format!("sha256:{}", c.to_string().repeat(64));
        let release = |tag: &str, pre: bool, draft: bool, assets: Vec<String>| {
            format!(
                r#"{{"tag_name":"{tag}","name":"larp {tag}","prerelease":{pre},"draft":{draft},"published_at":"2026-12-0{}T10:11:12Z","html_url":"https://example.invalid/releases/{tag}","assets":[{}]}}"#,
                if draft { 9 } else { 5 },
                assets.join(",")
            )
        };
        let list = [
            release(
                "v1.2.0-amd",
                true,
                true,
                vec![asset("larp-v1.2.0-windows-amd-FULL.zip", Some(&d('f')))],
            ),
            release(
                "v1.1.2-amd",
                true,
                false,
                vec![
                    asset("larp-v1.1.2-windows-amd-UPDATE.zip", Some(&d('1'))),
                    asset("larp-v1.1.2-windows-amd-FULL.zip", Some(&d('A'))),
                    asset("larp-v1.1.2-linux-amd-FULL.tar.gz", Some(&d('2'))),
                ],
            ),
            release(
                "v1.1.2",
                false,
                false,
                vec![
                    asset("larp-v1.1.2-windows-nvidia-UPDATE.zip", Some(&d('3'))),
                    asset("larp-v1.1.2-windows-nvidia-FULL.zip", Some(&d('b'))),
                ],
            ),
            release(
                "v1.1.1-amd",
                true,
                false,
                vec![asset("larp-v1.1.1-windows-amd-FULL.zip", Some(&d('c')))],
            ),
            release(
                "v1.1.1",
                false,
                false,
                vec![asset("larp-v1.1.1-windows-nvidia-FULL.zip", Some(&d('d')))],
            ),
        ];
        format!("[{}]", list.join(","))
    }

    #[test]
    fn the_amd_build_is_the_newest_non_draft_amd_full_zip_prerelease_allowed() {
        let info = pick_release(&releases_json(), Flavor::Amd).expect("a release");
        assert_eq!(info.tag, "v1.1.2-amd", "the draft v1.2.0-amd is skipped");
        assert!(info.prerelease);
        assert_eq!(info.asset_name, "larp-v1.1.2-windows-amd-FULL.zip");
        assert_eq!(info.sha256, "a".repeat(64), "digests are lower-cased");
        assert_eq!(info.size, 121_000_000);
        assert_eq!(info.size_mb(), 121);
        assert_eq!(info.date(), "2026-12-05");
        assert!(info.url.ends_with("larp-v1.1.2-windows-amd-FULL.zip"));
        assert_eq!(info.html_url, "https://example.invalid/releases/v1.1.2-amd");
        assert_eq!(info.flavor, Flavor::Amd);
    }

    #[test]
    fn the_standard_build_is_the_newest_stable_nvidia_full_zip() {
        let info = pick_release(&releases_json(), Flavor::Standard).expect("a release");
        assert_eq!(info.tag, "v1.1.2", "prereleases are skipped");
        assert!(!info.prerelease);
        assert_eq!(info.asset_name, "larp-v1.1.2-windows-nvidia-FULL.zip");
        assert_eq!(info.sha256, "b".repeat(64));
    }

    #[test]
    fn update_zips_and_other_platforms_are_never_picked() {
        // Only an UPDATE zip: no release.
        let json = r#"[{"tag_name":"v9","prerelease":false,"draft":false,"assets":[
            {"name":"larp-v9-windows-nvidia-UPDATE.zip","size":1,"browser_download_url":"u",
             "digest":"sha256:0000000000000000000000000000000000000000000000000000000000000000"}]}]"#;
        assert_eq!(
            pick_release(json, Flavor::Standard),
            Err(ReleaseError::NoRelease(Flavor::Standard))
        );
        assert_eq!(
            pick_release("[]", Flavor::Amd),
            Err(ReleaseError::NoRelease(Flavor::Amd))
        );
        // Only prereleases: nothing for the standard build.
        let pre = r#"[{"tag_name":"v9-rc","prerelease":true,"draft":false,"assets":[
            {"name":"larp-v9-windows-nvidia-FULL.zip","size":1,"browser_download_url":"u",
             "digest":"sha256:0000000000000000000000000000000000000000000000000000000000000000"}]}]"#;
        assert_eq!(
            pick_release(pre, Flavor::Standard),
            Err(ReleaseError::NoRelease(Flavor::Standard))
        );
    }

    #[test]
    fn an_asset_without_a_digest_is_refused() {
        for digest in ["null", "\"md5:abc\"", "\"sha256:xyz\"", "\"sha256:\""] {
            let json = format!(
                r#"[{{"tag_name":"v9","prerelease":false,"draft":false,"assets":[
                {{"name":"larp-v9-windows-nvidia-FULL.zip","size":1,"browser_download_url":"u","digest":{digest}}}]}}]"#
            );
            let error = pick_release(&json, Flavor::Standard).expect_err("refused");
            assert_eq!(
                error,
                ReleaseError::NoDigest("larp-v9-windows-nvidia-FULL.zip".into()),
                "{digest}"
            );
            assert!(error.to_string().contains("cannot be verified"));
        }
        // A missing digest key too.
        let json = r#"[{"tag_name":"v9","prerelease":false,"draft":false,"assets":[
            {"name":"larp-v9-windows-nvidia-FULL.zip","size":1,"browser_download_url":"u"}]}]"#;
        assert!(matches!(
            pick_release(json, Flavor::Standard),
            Err(ReleaseError::NoDigest(_))
        ));
        assert!(matches!(
            pick_release("not json", Flavor::Amd),
            Err(ReleaseError::Parse(_))
        ));
    }

    #[test]
    fn build_txt_and_the_marker_say_what_is_installed() {
        assert_eq!(
            parse_build_txt(
                "larp v1.1.2-amd [AMD] - amd-test 3b2e99f + PR #183 wide-heap shaders - bin\\larp.exe SHA-256 BABB\nmore"
            ),
            Some(("v1.1.2-amd".to_string(), Flavor::Amd))
        );
        assert_eq!(
            parse_build_txt("larp v1.1.2 [NVIDIA] - main abc"),
            Some(("v1.1.2".to_string(), Flavor::Standard))
        );
        assert_eq!(
            parse_build_txt("larp v1.0.9 [AMD] - x"),
            Some(("v1.0.9".to_string(), Flavor::Amd)),
            "the [AMD] tag of the line counts"
        );
        assert_eq!(parse_build_txt("something else"), None);
        assert_eq!(parse_build_txt(""), None);
        // A home: the marker wins, else BUILD.txt, else nothing.
        let home = tempfile::tempdir().expect("a temp dir");
        assert_eq!(read_installed(home.path()), None);
        std::fs::write(home.path().join("BUILD.txt"), "larp v1.1.1-amd [AMD] - x\n")
            .expect("write");
        let from_build = read_installed(home.path()).expect("from BUILD.txt");
        assert_eq!(
            (from_build.tag.as_str(), from_build.build),
            ("v1.1.1-amd", Flavor::Amd)
        );
        assert_eq!(from_build.installed_at, 0);
        let marker = Installed {
            tag: "v1.1.2".into(),
            build: Flavor::Standard,
            asset: "larp-v1.1.2-windows-nvidia-FULL.zip".into(),
            sha256: "b".repeat(64),
            installed_at: 1_800_000_000,
        };
        write_marker(home.path(), &marker).expect("written");
        assert_eq!(read_installed(home.path()), Some(marker));
        // A broken marker falls back to BUILD.txt.
        std::fs::write(home.path().join(MARKER_NAME), "tag = ").expect("write");
        assert_eq!(
            read_installed(home.path()).map(|i| i.tag),
            Some("v1.1.1-amd".to_string())
        );
    }

    #[test]
    fn versions_compare_by_their_numbers() {
        use std::cmp::Ordering::{Equal, Greater, Less};
        assert_eq!(version_key("v1.1.2-amd"), [1, 1, 2]);
        assert_eq!(version_key("1.10"), [1, 10]);
        assert_eq!(version_key("v2"), [2]);
        assert_eq!(compare_versions("v1.1.2-amd", "v1.1.2"), Equal);
        assert_eq!(compare_versions("v1.1.2", "v1.1.10"), Less);
        assert_eq!(compare_versions("v1.2", "v1.1.9"), Greater);
        assert_eq!(compare_versions("v1.1", "v1.1.0"), Equal);
        assert_eq!(compare_versions("v1.0.11-amd", "v1.1.0-amd"), Less);
    }

    fn latest(tag: &str, flavor: Flavor) -> ReleaseInfo {
        ReleaseInfo {
            tag: tag.into(),
            name: tag.into(),
            flavor,
            prerelease: false,
            published_at: String::new(),
            html_url: String::new(),
            asset_name: String::new(),
            size: 0,
            url: String::new(),
            sha256: String::new(),
            history: Vec::new(),
        }
    }

    fn installed(tag: &str, build: Flavor) -> Installed {
        Installed {
            tag: tag.into(),
            build,
            asset: String::new(),
            sha256: String::new(),
            installed_at: 0,
        }
    }

    #[test]
    fn the_decision_table() {
        let amd = latest("v1.1.2-amd", Flavor::Amd);
        // Nothing installed.
        assert_eq!(decide(None, &amd, Flavor::Amd), Action::Install);
        // Older, same build.
        assert_eq!(
            decide(
                Some(&installed("v1.1.1-amd", Flavor::Amd)),
                &amd,
                Flavor::Amd
            ),
            Action::Update
        );
        // The same and newer: up to date.
        assert_eq!(
            decide(
                Some(&installed("v1.1.2-amd", Flavor::Amd)),
                &amd,
                Flavor::Amd
            ),
            Action::UpToDate
        );
        assert_eq!(
            decide(
                Some(&installed("v1.3.0-amd", Flavor::Amd)),
                &amd,
                Flavor::Amd
            ),
            Action::UpToDate
        );
        // The other build: a switch, whatever the versions.
        assert_eq!(
            decide(
                Some(&installed("v1.1.2", Flavor::Standard)),
                &amd,
                Flavor::Amd
            ),
            Action::Switch
        );
        assert_eq!(
            decide(
                Some(&installed("v1.0.0-amd", Flavor::Amd)),
                &latest("v1.1.2", Flavor::Standard),
                Flavor::Standard
            ),
            Action::Switch
        );
    }

    #[test]
    fn a_download_is_verified_while_it_streams() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let dest = dir.path().join("downloads").join("larp.zip");
        let bytes = vec![7u8; 300_000];
        let digest = {
            let mut h = Sha256::new();
            h.update(&bytes);
            hex(&h.finalize())
        };
        // A matching digest: the .part becomes the file, progress counts.
        let progress = Progress::default();
        stream_to_file(
            &mut Cursor::new(bytes.clone()),
            300_000,
            &dest,
            &digest,
            &progress,
        )
        .expect("downloaded");
        assert_eq!(std::fs::read(&dest).expect("read"), bytes);
        assert!(!dir.path().join("downloads").join("larp.zip.part").exists());
        assert_eq!(progress.stage(), Stage::Verifying);
        assert_eq!(sha256_file(&dest).expect("hash"), digest);
        // The digest may be upper case.
        std::fs::remove_file(&dest).expect("removed");
        stream_to_file(
            &mut Cursor::new(bytes.clone()),
            0,
            &dest,
            &digest.to_uppercase(),
            &Progress::default(),
        )
        .expect("downloaded");
        // A mismatch: the .part is deleted, nothing is left, the error says so.
        let other = dir.path().join("downloads").join("other.zip");
        let error = stream_to_file(
            &mut Cursor::new(bytes.clone()),
            300_000,
            &other,
            &"0".repeat(64),
            &Progress::default(),
        )
        .expect_err("a mismatch");
        assert!(
            matches!(error, ReleaseError::DigestMismatch { .. }),
            "{error}"
        );
        assert!(!other.exists());
        assert!(!dir.path().join("downloads").join("other.zip.part").exists());
        // A mismatch does not disturb an existing good file either.
        assert!(dest.is_file());
    }

    #[test]
    fn a_cancelled_download_leaves_nothing() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let dest = dir.path().join("larp.zip");
        let progress = Progress::default();
        progress.cancel();
        let error = stream_to_file(
            &mut Cursor::new(vec![1u8; 1000]),
            1000,
            &dest,
            &"0".repeat(64),
            &progress,
        )
        .expect_err("cancelled");
        assert_eq!(error, ReleaseError::Cancelled);
        assert!(!dest.exists() && !dir.path().join("larp.zip.part").exists());
    }

    /// A zip in a temp file: `(entry name, content)`; a name ending with `/`
    /// is a folder.
    fn make_zip(dir: &Path, name: &str, entries: &[(&str, &str)]) -> PathBuf {
        let path = dir.join(name);
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&path).expect("a zip"));
        for (entry, content) in entries {
            if entry.ends_with('/') {
                writer
                    .add_directory(*entry, SimpleFileOptions::default())
                    .expect("a folder");
            } else {
                writer
                    .start_file(*entry, SimpleFileOptions::default())
                    .expect("an entry");
                writer.write_all(content.as_bytes()).expect("content");
            }
        }
        writer.finish().expect("finished");
        path
    }

    /// A FULL package: everything under `Larp/`, like the real one.
    fn full_package(dir: &Path, version: &str, extra_bin: &[(&str, &str)]) -> PathBuf {
        let mut entries: Vec<(String, String)> = vec![
            ("Larp/".into(), String::new()),
            (
                "Larp/BUILD.txt".into(),
                format!("larp {version} [AMD] - test\n"),
            ),
            ("Larp/README.txt".into(), format!("readme {version}")),
            ("Larp/options.ini".into(), "packaged options".into()),
            ("Larp/controls.example.ini".into(), "example".into()),
            ("Larp/bin/".into(), String::new()),
            ("Larp/bin/larp.exe".into(), format!("MZ {version}")),
            ("Larp/bin/D3D12/D3D12Core.dll".into(), "core".into()),
            (
                "Larp/bin/fsr/amd_fidelityfx_loader_dx12.dll".into(),
                "l".into(),
            ),
            (
                "Larp/bin/fsr/amd_fidelityfx_upscaler_dx12.dll".into(),
                "u".into(),
            ),
            (
                "Larp/bin/fsr/amd_fidelityfx_framegeneration_dx12.dll".into(),
                "g".into(),
            ),
            ("Larp/bin/dlss/nvngx_dlss.dll".into(), "d".into()),
            ("Larp/bin/dlss/nvngx_dlssg.dll".into(), "g".into()),
            ("Larp/bin/shader-replace/a/b.cso".into(), "shader".into()),
        ];
        for (name, content) in extra_bin {
            entries.push((format!("Larp/bin/{name}"), (*content).to_string()));
        }
        let refs: Vec<(&str, &str)> = entries
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        make_zip(dir, &format!("full-{version}.zip"), &refs)
    }

    fn marker(tag: &str) -> Installed {
        installed(tag, Flavor::Amd)
    }

    fn list_files(root: &Path) -> Vec<String> {
        fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir)
                .expect("a dir")
                .filter_map(Result::ok)
            {
                let path = entry.path();
                let relative = path
                    .strip_prefix(root)
                    .expect("inside")
                    .to_string_lossy()
                    .replace('\\', "/");
                if path.is_dir() {
                    out.push(format!("{relative}/"));
                    walk(&path, root, out);
                } else {
                    out.push(relative);
                }
            }
        }
        let mut out = Vec::new();
        walk(root, root, &mut out);
        out.sort();
        out
    }

    #[test]
    fn a_first_install_unpacks_the_package_into_the_home() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir
            .path()
            .join("Documents")
            .join("emu-launcher")
            .join("larp");
        let zip = full_package(dir.path(), "v1.1.2-amd", &[]);
        let report = install_zip(
            &zip,
            &home,
            &marker("v1.1.2-amd"),
            &[],
            &Progress::default(),
        )
        .expect("installed");
        assert_eq!(report.files, 12);
        assert!(report.kept.is_empty());
        for relative in [
            "bin/larp.exe",
            "bin/fsr/amd_fidelityfx_loader_dx12.dll",
            "bin/dlss/nvngx_dlss.dll",
            "bin/dlss/nvngx_dlssg.dll",
            "bin/D3D12/D3D12Core.dll",
            "bin/shader-replace/a/b.cso",
            "BUILD.txt",
            "README.txt",
            "options.ini",
            "controls.example.ini",
            MARKER_NAME,
        ] {
            assert!(
                home.join(relative).is_file(),
                "{relative}: {:?}",
                list_files(&home)
            );
        }
        // No staging or old-bin leftovers, no Larp\ folder.
        assert!(!home.join(".staging").exists() && !home.join(".old-bin").exists());
        assert!(!home.join("Larp").exists());
        // The marker is what was asked.
        assert_eq!(read_installed(&home), Some(marker("v1.1.2-amd")));
        // It is a package install now, and its parts are seen.
        let exe = home.join("bin").join("larp.exe");
        assert_eq!(package_root(&exe), Some(home.clone()));
        let included = included_in(&home.join("bin"));
        assert!(
            included.fsr_upscaling
                && included.fsr_frame_generation
                && included.dlss_upscaling
                && included.dlss_frame_generation
                && included.d3d12_runtime
                && included.shaders
        );
    }

    #[test]
    fn an_update_replaces_bin_wholesale_and_keeps_the_users_files() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("larp");
        let first = full_package(
            dir.path(),
            "v1.1.1-amd",
            &[("stale.dll", "old"), ("shader-replace/old.cso", "x")],
        );
        install_zip(
            &first,
            &home,
            &marker("v1.1.1-amd"),
            &[],
            &Progress::default(),
        )
        .expect("first");
        // The user's own files and folders.
        std::fs::create_dir_all(home.join("cache")).expect("cache");
        std::fs::create_dir_all(home.join("data").join("7952987A")).expect("data");
        std::fs::create_dir_all(home.join("logs")).expect("logs");
        std::fs::write(home.join("cache").join("shaders.bin"), "cache").expect("cache file");
        std::fs::write(
            home.join("data").join("7952987A").join("settings.ini"),
            "mine",
        )
        .expect("ini");
        std::fs::write(home.join("logs").join("run.log"), "log").expect("log");
        std::fs::write(home.join("game-dir.txt"), "D:\\Games\\Example").expect("game dir");
        std::fs::write(home.join("controls.ini"), "my controls").expect("controls");
        std::fs::write(home.join("options.ini"), "my options").expect("options");
        // The update.
        let second = full_package(dir.path(), "v1.1.2-amd", &[("new.dll", "new")]);
        let report = install_zip(
            &second,
            &home,
            &marker("v1.1.2-amd"),
            &[],
            &Progress::default(),
        )
        .expect("update");
        // bin\ is the new one: the stale file is gone, the new one is there.
        assert!(!home.join("bin").join("stale.dll").exists());
        assert!(
            !home
                .join("bin")
                .join("shader-replace")
                .join("old.cso")
                .exists()
        );
        assert_eq!(
            std::fs::read_to_string(home.join("bin").join("new.dll")).expect("new"),
            "new"
        );
        assert_eq!(
            std::fs::read_to_string(home.join("bin").join("larp.exe")).expect("exe"),
            "MZ v1.1.2-amd"
        );
        // The package's top-level files are refreshed...
        assert_eq!(
            std::fs::read_to_string(home.join("README.txt")).expect("readme"),
            "readme v1.1.2-amd"
        );
        assert!(
            std::fs::read_to_string(home.join("BUILD.txt"))
                .expect("build")
                .contains("v1.1.2-amd")
        );
        // ...the user's are kept.
        assert_eq!(
            std::fs::read_to_string(home.join("options.ini")).expect("options"),
            "my options"
        );
        assert_eq!(
            std::fs::read_to_string(home.join("controls.ini")).expect("controls"),
            "my controls"
        );
        assert_eq!(report.kept, ["options.ini"]);
        assert_eq!(
            std::fs::read_to_string(home.join("cache").join("shaders.bin")).expect("c"),
            "cache"
        );
        assert_eq!(
            std::fs::read_to_string(home.join("data").join("7952987A").join("settings.ini"))
                .expect("d"),
            "mine"
        );
        assert_eq!(
            std::fs::read_to_string(home.join("logs").join("run.log")).expect("l"),
            "log"
        );
        assert_eq!(
            std::fs::read_to_string(home.join("game-dir.txt")).expect("g"),
            "D:\\Games\\Example"
        );
        assert_eq!(
            read_installed(&home).map(|i| i.tag),
            Some("v1.1.2-amd".to_string())
        );
        assert!(!home.join(".staging").exists() && !home.join(".old-bin").exists());
    }

    #[test]
    fn a_package_never_overwrites_the_users_data_folders_even_if_it_has_them() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("larp");
        std::fs::create_dir_all(home.join("data")).expect("data");
        std::fs::write(home.join("data").join("keep.txt"), "mine").expect("file");
        std::fs::write(home.join("game-dir.txt"), "mine").expect("file");
        let zip = make_zip(
            dir.path(),
            "odd.zip",
            &[
                ("Larp/bin/larp.exe", "MZ"),
                ("Larp/data/keep.txt", "from the package"),
                ("Larp/game-dir.txt", "from the package"),
                ("Larp/logs/x.log", "from the package"),
            ],
        );
        install_zip(&zip, &home, &marker("v1"), &[], &Progress::default()).expect("installed");
        assert_eq!(
            std::fs::read_to_string(home.join("data").join("keep.txt")).expect("k"),
            "mine"
        );
        assert_eq!(
            std::fs::read_to_string(home.join("game-dir.txt")).expect("g"),
            "mine"
        );
        assert!(!home.join("logs").exists());
    }

    #[test]
    fn the_larp_prefix_is_stripped_and_root_level_entries_are_handled() {
        let dir = tempfile::tempdir().expect("a temp dir");
        // The real UPDATE zip's oddity: entries at the root without `Larp/`,
        // mixed with the lower-case prefix.
        let zip = make_zip(
            dir.path(),
            "mixed.zip",
            &[
                ("bin/larp.exe", "MZ root"),
                ("bin/shader-replace/root.cso", "r"),
                ("larp/README.txt", "lower-case prefix"),
                ("LARP/BUILD.txt", "larp v2 [AMD] - x"),
                ("README.md", "at the root"),
            ],
        );
        let home = dir.path().join("home");
        install_zip(&zip, &home, &marker("v2"), &[], &Progress::default()).expect("installed");
        assert_eq!(
            std::fs::read_to_string(home.join("bin").join("larp.exe")).expect("exe"),
            "MZ root"
        );
        assert!(
            home.join("bin")
                .join("shader-replace")
                .join("root.cso")
                .is_file()
        );
        assert_eq!(
            std::fs::read_to_string(home.join("README.txt")).expect("r"),
            "lower-case prefix"
        );
        assert!(home.join("BUILD.txt").is_file() && home.join("README.md").is_file());
    }

    #[test]
    fn an_unsafe_entry_fails_the_install_and_leaves_the_home_untouched() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("home");
        let good = full_package(dir.path(), "v1", &[]);
        install_zip(&good, &home, &marker("v1"), &[], &Progress::default()).expect("first");
        let before = list_files(&home);
        let bytes_before = std::fs::read(home.join("bin").join("larp.exe")).expect("exe");
        for evil in [
            "../evil.txt",
            "Larp/../../evil.txt",
            "/abs/evil.txt",
            "C:/evil.txt",
        ] {
            let zip = make_zip(
                dir.path(),
                "evil.zip",
                &[("Larp/bin/larp.exe", "MZ new"), (evil, "pwned")],
            );
            let error = install_zip(&zip, &home, &marker("v2"), &[], &Progress::default())
                .expect_err("rejected");
            assert!(matches!(error, ReleaseError::BadZip(_)), "{evil}: {error}");
        }
        assert_eq!(list_files(&home), before, "the home is as it was");
        assert_eq!(
            std::fs::read(home.join("bin").join("larp.exe")).expect("exe"),
            bytes_before
        );
        assert!(!dir.path().join("evil.txt").exists());
        assert!(
            !dir.path()
                .parent()
                .expect("parent")
                .join("evil.txt")
                .exists()
        );
    }

    #[test]
    fn a_zip_without_larp_exe_fails_and_leaves_the_home_untouched() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("home");
        let good = full_package(dir.path(), "v1", &[]);
        install_zip(&good, &home, &marker("v1"), &[], &Progress::default()).expect("first");
        let before = list_files(&home);
        let bad = make_zip(
            dir.path(),
            "bad.zip",
            &[("Larp/README.txt", "x"), ("Larp/bin/other.dll", "x")],
        );
        assert_eq!(
            install_zip(&bad, &home, &marker("v2"), &[], &Progress::default()),
            Err(ReleaseError::NoLarpExe)
        );
        assert_eq!(list_files(&home), before);
        // Not a zip at all.
        let junk = dir.path().join("junk.zip");
        std::fs::write(&junk, "not a zip").expect("junk");
        assert!(matches!(
            install_zip(&junk, &home, &marker("v2"), &[], &Progress::default()),
            Err(ReleaseError::BadZip(_))
        ));
        assert_eq!(list_files(&home), before);
    }

    #[test]
    fn a_running_larp_and_a_source_clone_are_refused() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("home");
        let zip = full_package(dir.path(), "v1", &[]);
        install_zip(&zip, &home, &marker("v1"), &[], &Progress::default()).expect("first");
        let before = list_files(&home);
        // larp.exe of this home runs (any case of the path).
        let running = vec![PathBuf::from(
            home.join("bin")
                .join("larp.exe")
                .to_string_lossy()
                .to_uppercase(),
        )];
        assert_eq!(
            install_zip(&zip, &home, &marker("v2"), &running, &Progress::default()),
            Err(ReleaseError::LarpRunning)
        );
        // Another larp.exe running elsewhere does not matter.
        let elsewhere = vec![PathBuf::from(r"D:\other\larp.exe")];
        install_zip(&zip, &home, &marker("v2"), &elsewhere, &Progress::default()).expect("fine");
        // A source clone.
        let clone = dir.path().join("clone");
        std::fs::create_dir_all(&clone).expect("clone");
        std::fs::write(clone.join(".larp-root"), "").expect("marker");
        assert_eq!(
            install_zip(&zip, &clone, &marker("v1"), &[], &Progress::default()),
            Err(ReleaseError::SourceClone)
        );
        assert_eq!(list_files(&clone), [".larp-root"]);
        let _ = before;
    }

    #[test]
    fn run_setup_installs_then_reports_up_to_date_without_the_network() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("home");
        let downloads = dir.path().join("downloads");
        // A release list whose FULL asset is a local file: build the zip,
        // hash it, and point the "download" at nothing (the zip is already in
        // the downloads folder with the right digest, so it is reused).
        let zip = full_package(dir.path(), "v1.1.2-amd", &[]);
        let digest = sha256_file(&zip).expect("hash");
        std::fs::create_dir_all(&downloads).expect("downloads");
        std::fs::copy(&zip, downloads.join("larp-v1.1.2-windows-amd-FULL.zip")).expect("copy");
        let json = format!(
            r#"[{{"tag_name":"v1.1.2-amd","name":"larp v1.1.2-amd","prerelease":true,"draft":false,
            "published_at":"2026-12-05T10:00:00Z","html_url":"https://example.invalid/r",
            "assets":[{{"name":"larp-v1.1.2-windows-amd-FULL.zip","size":1,
            "browser_download_url":"https://example.invalid/never-fetched","digest":"sha256:{digest}"}}]}}]"#
        );
        let request = SetupRequest {
            home: home.clone(),
            flavor: Flavor::Amd,
            downloads: downloads.clone(),
        };
        let mut log = Vec::new();
        let outcome = run_setup(
            &request,
            Some(json.clone()),
            &Vec::new,
            &Progress::default(),
            &mut |line| log.push(line.to_string()),
        )
        .expect("installed");
        match &outcome {
            Outcome::Installed { tag, report } => {
                assert_eq!(tag, "v1.1.2-amd");
                assert!(report.files > 0);
            }
            other => panic!("{other:?}"),
        }
        assert!(
            outcome.summary().starts_with("larp v1.1.2-amd installed"),
            "{}",
            outcome.summary()
        );
        assert!(home.join("bin").join("larp.exe").is_file());
        assert!(
            !home.join("data").exists(),
            "saves are in the shared folder, an install makes no data folder"
        );
        assert!(
            !downloads.join("larp-v1.1.2-windows-amd-FULL.zip").exists(),
            "the zip is deleted"
        );
        assert!(log.iter().any(|l| l.contains("verified")), "{log:?}");
        // Again: up to date, nothing downloaded or touched.
        let again = run_setup(
            &request,
            Some(json.clone()),
            &Vec::new,
            &Progress::default(),
            &mut |_| {},
        )
        .expect("checked");
        assert_eq!(
            again,
            Outcome::UpToDate {
                tag: "v1.1.2-amd".into()
            }
        );
        // The other build is a switch (the digest list has no standard zip:
        // an error, and nothing changes).
        let switch = SetupRequest {
            flavor: Flavor::Standard,
            ..request.clone()
        };
        assert_eq!(
            run_setup(
                &switch,
                Some(json),
                &Vec::new,
                &Progress::default(),
                &mut |_| {}
            ),
            Err(ReleaseError::NoRelease(Flavor::Standard))
        );
        assert_eq!(
            read_installed(&home).map(|i| i.tag),
            Some("v1.1.2-amd".to_string())
        );
    }

    #[test]
    fn rate_limits_and_statuses_read_well() {
        assert!(matches!(
            status_error(403, None),
            ReleaseError::RateLimited(_)
        ));
        assert!(matches!(
            status_error(429, Some("0")),
            ReleaseError::RateLimited(_)
        ));
        assert_eq!(status_error(500, None), ReleaseError::Http(500));
        let message = status_error(403, None).to_string();
        assert!(message.contains("limiting requests"), "{message}");
        assert!(user_agent().starts_with("emu-launcher/"));
    }

    /// The real GitHub, end to end, into a temp home that is not the user's:
    /// `EMU_LAUNCHER_E2E_HOME` names it (and the test stays out of
    /// Documents). Run with `--ignored --nocapture`.
    #[test]
    #[ignore = "downloads a ~120 MB package from GitHub into EMU_LAUNCHER_E2E_HOME"]
    fn the_real_setup_against_github() {
        let Some(root) = std::env::var_os("EMU_LAUNCHER_E2E_HOME") else {
            eprintln!("skipped: EMU_LAUNCHER_E2E_HOME is not set");
            return;
        };
        let root = PathBuf::from(root);
        let request = SetupRequest {
            home: root.join("larp"),
            flavor: Flavor::Amd,
            downloads: root.join("downloads"),
        };
        let progress = Progress::default();
        let latest = check_latest(Flavor::Amd).expect("the latest release");
        println!("LATEST {latest:#?}");
        let outcome = run_setup(
            &request,
            None,
            &crate::settings::larp_ini::running_larp_images,
            &progress,
            &mut |line| println!("LOG {line}"),
        )
        .expect("the setup");
        println!("OUTCOME {}", outcome.summary());
        println!(
            "TREE {:#?}",
            list_files(&request.home)
                .iter()
                .filter(|f| !f.contains("shader-replace/"))
                .collect::<Vec<_>>()
        );
        println!("INCLUDED {:?}", included_in(&request.home.join("bin")));
        println!("INSTALLED {:?}", read_installed(&request.home));
        let again = run_setup(
            &request,
            None,
            &crate::settings::larp_ini::running_larp_images,
            &Progress::default(),
            &mut |line| println!("LOG {line}"),
        )
        .expect("the second setup");
        println!("AGAIN {}", again.summary());
        assert!(matches!(again, Outcome::UpToDate { .. }));
        // What a launch of this install would run (nothing is started): a
        // dummy game file in the same temp folder.
        let game = root.join("game").join("game_scarlett_master.exe");
        std::fs::create_dir_all(game.parent().expect("a folder")).expect("game dir");
        std::fs::write(&game, b"MZ").expect("a dummy game");
        let settings = crate::settings::Settings {
            larp_home: Some(request.home.clone()),
            game_exe: Some(game),
            ..Default::default()
        };
        let spec = crate::launch::larp::spec(&settings).expect("a launch spec");
        println!("SPEC program: {}", spec.program.display());
        println!("SPEC cwd: {}", spec.cwd.display());
        println!("SPEC args: {:?}", spec.args);
        for (key, value) in &spec.env {
            println!("SPEC env {key}={value}");
        }
        assert_eq!(spec.program, request.home.join("bin").join("larp.exe"));
        assert_eq!(spec.cwd, request.home);
    }

    /// Updates a COPY of an installed larp (made by hand into
    /// `$EMU_LAUNCHER_E2E_HOME\larp`, without `data\` and `cache\`, plus a
    /// `cache\keep.txt`, a `logs\keep.txt` and an edited `options.ini`) to the
    /// newest AMD release on GitHub. Run with `--ignored --nocapture`.
    #[test]
    #[ignore = "downloads a ~120 MB package from GitHub into the copy named by EMU_LAUNCHER_E2E_HOME"]
    fn the_real_update_of_a_copied_install() {
        let Some(root) = std::env::var_os("EMU_LAUNCHER_E2E_HOME") else {
            eprintln!("skipped: EMU_LAUNCHER_E2E_HOME is not set");
            return;
        };
        let root = PathBuf::from(root);
        let home = root.join("larp");
        let request = SetupRequest {
            home: home.clone(),
            flavor: Flavor::Amd,
            downloads: root.join("downloads"),
        };
        let before = read_installed(&home).expect("an installed larp in the copy");
        let exe_before = sha256_file(&home.join("bin").join("larp.exe")).expect("hash");
        let options_before = std::fs::read_to_string(home.join("options.ini")).expect("options");
        println!("BEFORE tag={} larp.exe sha256={exe_before}", before.tag);
        println!("BEFORE options.ini={options_before:?}");
        println!(
            "BEFORE top level: {:?}",
            std::fs::read_dir(&home)
                .expect("home")
                .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        );
        let outcome = run_setup(
            &request,
            None,
            &crate::settings::larp_ini::running_larp_images,
            &Progress::default(),
            &mut |line| println!("LOG {line}"),
        )
        .expect("the update");
        println!("OUTCOME {}", outcome.summary());
        let Outcome::Updated { from, tag, report } = &outcome else {
            panic!("expected an update, got {outcome:?}");
        };
        assert_eq!(*from, before.tag);
        assert_eq!(
            compare_versions(tag, from),
            std::cmp::Ordering::Greater,
            "{tag} is newer than {from}"
        );
        println!("REPORT files={} kept={:?}", report.files, report.kept);
        // bin\ was replaced by the new release's.
        let exe_after = sha256_file(&home.join("bin").join("larp.exe")).expect("hash");
        println!("AFTER larp.exe sha256={exe_after}");
        assert_ne!(exe_after, exe_before, "bin\\larp.exe changed");
        let build = std::fs::read_to_string(home.join("BUILD.txt")).expect("BUILD.txt");
        println!(
            "AFTER BUILD.txt first line: {}",
            build.lines().next().unwrap_or("")
        );
        let declared = build
            .lines()
            .next()
            .and_then(|line| line.rsplit_once("SHA-256 "))
            .map(|(_, hash)| hash.trim().to_lowercase());
        if let Some(declared) = &declared {
            assert_eq!(
                *declared, exe_after,
                "the new BUILD.txt names the new larp.exe's hash"
            );
        }
        assert_eq!(
            parse_build_txt(&build).map(|(t, _)| t).as_deref(),
            Some(tag.as_str())
        );
        let marker = read_installed(&home).expect("the marker");
        println!(
            "AFTER marker tag={} asset={} sha256={}",
            marker.tag, marker.asset, marker.sha256
        );
        assert_eq!(marker.tag, *tag);
        // What is the user's stays.
        assert!(home.join("cache").join("keep.txt").is_file(), "cache kept");
        assert!(home.join("logs").join("keep.txt").is_file(), "logs kept");
        assert_eq!(
            std::fs::read_to_string(home.join("options.ini")).expect("options"),
            options_before,
            "the edited options.ini is kept"
        );
        // The flags list of the new tag was saved; no data folder was made.
        let flags = home.join(crate::larp_flags::SAVED_NAME);
        assert!(flags.is_file(), "the flags list for {tag} is saved");
        println!(
            "AFTER flags doc: {} bytes",
            std::fs::metadata(&flags).expect("meta").len()
        );
        let catalog = crate::larp_flags::catalog_for(None, &home);
        println!(
            "AFTER catalog source: {} ({} flags)",
            catalog.source,
            catalog.count()
        );
        assert_eq!(catalog.source, format!("larp's docs for {tag}"));
        assert!(!home.join("data").exists(), "no data folder in the home");
        println!(
            "AFTER top level: {:?}",
            std::fs::read_dir(&home)
                .expect("home")
                .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        );
        // And again: up to date.
        let again = run_setup(
            &request,
            None,
            &crate::settings::larp_ini::running_larp_images,
            &Progress::default(),
            &mut |line| println!("LOG {line}"),
        )
        .expect("the second run");
        println!("AGAIN {}", again.summary());
        assert!(matches!(again, Outcome::UpToDate { .. }));
    }

    // -- hotfix tags -----------------------------------------------------------------------

    #[test]
    fn a_hotfix_suffix_makes_a_tag_newer_and_the_rest_compares_as_before() {
        use std::cmp::Ordering::{Equal, Greater};
        assert_eq!(version_key("v1.1.12-amd.2"), [1, 1, 12, 2]);
        assert_eq!(version_key("v1.1.12-amd"), [1, 1, 12]);
        assert_eq!(compare_versions("v1.1.12-amd.2", "v1.1.12-amd"), Greater);
        assert_eq!(compare_versions("v1.1.13-amd", "v1.1.12-amd.2"), Greater);
        assert_eq!(
            compare_versions("v1.1.12", "v1.1.12-amd"),
            Equal,
            "no hotfix"
        );
        assert_eq!(
            compare_versions("v1.0.7-amd-test.2", "v1.0.7-amd-test.1"),
            Greater
        );
        assert_eq!(
            compare_versions("v0.3.1", "v0.3.0"),
            Greater,
            "the launcher's own tags"
        );
        assert_eq!(compare_versions("v0.3.0", "0.3.0"), Equal);
        assert_eq!(
            compare_versions("v1.1.12-amd.10", "v1.1.12-amd.9"),
            Greater,
            "numbers, not text"
        );
        // A number inside a word is not a hotfix.
        assert_eq!(version_key("v1.2.0-amd64"), [1, 2, 0]);
        assert_eq!(version_key("v1.2.0-rc1"), [1, 2, 0]);
        // The older checks hold.
        assert_eq!(compare_versions("v0.10.0", "0.9.0"), Greater);
        assert_eq!(compare_versions("v1.1.2-amd", "v1.1.2"), Equal);
    }

    #[test]
    fn a_hotfix_of_the_installed_release_is_an_update() {
        let installed = installed("v1.1.12-amd", Flavor::Amd);
        assert_eq!(
            decide(
                Some(&installed),
                &latest("v1.1.12-amd.2", Flavor::Amd),
                Flavor::Amd
            ),
            Action::Update
        );
        assert_eq!(
            decide(
                Some(&installed),
                &latest("v1.1.12-amd", Flavor::Amd),
                Flavor::Amd
            ),
            Action::UpToDate
        );
        let hotfixed = self::installed("v1.1.12-amd.2", Flavor::Amd);
        assert_eq!(
            decide(
                Some(&hotfixed),
                &latest("v1.1.12-amd.2", Flavor::Amd),
                Flavor::Amd
            ),
            Action::UpToDate
        );
        assert_eq!(
            decide(
                Some(&hotfixed),
                &latest("v1.1.13-amd", Flavor::Amd),
                Flavor::Amd
            ),
            Action::Update
        );
    }

    #[test]
    fn a_hotfix_release_is_picked_over_the_release_it_fixes() {
        let digest = "a".repeat(64);
        let release = |tag: &str, zip: &str, extra_asset: &str| {
            format!(
                r#"{{"tag_name":"{tag}","prerelease":true,"draft":false,"published_at":"2026-12-06T01:00:00Z","body":"","assets":[{extra_asset}{{"name":"{zip}","size":1,"browser_download_url":"https://example.invalid/{zip}","digest":"sha256:{digest}"}}]}}"#
            )
        };
        let json = format!(
            "[{},{}]",
            release(
                "v1.1.12-amd.2",
                "larp-v1.1.12.2-windows-amd-FULL.zip",
                &format!(
                    r#"{{"name":"larp-v1.1.12.2-windows-amd-UPDATE.zip","size":1,"browser_download_url":"x","digest":"sha256:{digest}"}},"#
                )
            ),
            release("v1.1.12-amd", "larp-v1.1.12-windows-amd-FULL.zip", "")
        );
        let info = pick_release(&json, Flavor::Amd).expect("a release");
        assert_eq!(info.tag, "v1.1.12-amd.2");
        assert_eq!(info.asset_name, "larp-v1.1.12.2-windows-amd-FULL.zip");
        assert_eq!(
            info.history
                .iter()
                .map(|n| n.tag.as_str())
                .collect::<Vec<_>>(),
            ["v1.1.12-amd.2", "v1.1.12-amd"]
        );
    }

    #[test]
    fn a_build_txt_with_a_hotfix_tag_is_the_amd_build() {
        assert_eq!(
            parse_build_txt("larp v1.1.12-amd.2 [AMD] - amd-test 3b2e99f"),
            Some(("v1.1.12-amd.2".to_string(), Flavor::Amd))
        );
        // The tag alone is enough, without the bracket.
        assert_eq!(
            parse_build_txt("larp v1.1.12-amd.2 - x"),
            Some(("v1.1.12-amd.2".to_string(), Flavor::Amd))
        );
        assert_eq!(
            parse_build_txt("larp v1.1.12.2 [NVIDIA] - x"),
            Some(("v1.1.12.2".to_string(), Flavor::Standard))
        );
    }

    // -- the notes' shader wording ---------------------------------------------------------------

    #[test]
    fn larps_real_release_note_lines_are_read() {
        use ShaderCache::{Full, None as No};
        let p = parse_shader_cache;
        assert_eq!(
            p(
                "> **Shader Cache Impact vs `v1.1.12-amd`: NONE.** If you already ran the earlier build, nothing recompiles."
            ),
            Some(No)
        );
        assert_eq!(
            p("> **Shader Cache Impact: FULL once on first launch**"),
            Some(Full)
        );
        assert_eq!(
            p("## Shader Cache Compatibility: **NONE** (Zero Recompile vs `v1.1.7`–`v1.1.11`!)"),
            Some(No)
        );
        assert_eq!(
            p("**Shader/pipeline cache (from v1.1.7-amd): FULL** — the shader translator changed"),
            Some(Full)
        );
        // Today's handling of the split line: not a plain value, so unknown.
        assert_eq!(
            p(
                "**Shader/pipeline cache (updating from v1.1.1): NVIDIA zip = NONE** and the AMD zip rebuilds"
            ),
            None
        );
        // The first word after the colon decides; the text before and after
        // does not; the earlier forms still work.
        assert_eq!(
            p("Shader Cache Impact: partial rebuild of a few shaders"),
            Some(ShaderCache::Partial)
        );
        assert_eq!(p("shader cache impact : **None**"), Some(No));
        assert_eq!(
            p("The shader cache is kept: FULL is not needed"),
            None,
            "prose is not a verdict"
        );
        assert_eq!(p("Shader Cache Impact vs v1.1.12-amd"), None, "no colon");
        // The lines may sit anywhere in a longer body.
        let body = "# larp v1.1.12-amd.2\n\nFixes.\n\n> **Shader Cache Impact vs `v1.1.12-amd`: NONE.** Same.\n\nMore.";
        assert_eq!(p(body), Some(No));
    }

    #[test]
    fn the_hotfix_popup_says_no_shader_recompile_when_its_notes_say_none() {
        let digest = "b".repeat(64);
        let release = |tag: &str, zip: &str, body: &str| {
            format!(
                r#"{{"tag_name":"{tag}","prerelease":true,"draft":false,"body":{},"assets":[{{"name":"{zip}","size":1,"browser_download_url":"x","digest":"sha256:{digest}"}}]}}"#,
                serde_json::to_string(body).expect("json")
            )
        };
        let json = format!(
            "[{},{}]",
            release(
                "v1.1.12-amd.2",
                "larp-v1.1.12.2-windows-amd-FULL.zip",
                "> **Shader Cache Impact vs `v1.1.12-amd`: NONE.** If you already ran it, nothing recompiles."
            ),
            release(
                "v1.1.12-amd",
                "larp-v1.1.12-windows-amd-FULL.zip",
                "**Shader/pipeline cache (from v1.1.7-amd): FULL** — the shader translator changed"
            )
        );
        let info = pick_release(&json, Flavor::Amd).expect("a release");
        assert_eq!(info.tag, "v1.1.12-amd.2");
        // From v1.1.12-amd only the hotfix is newer, and it says NONE.
        assert_eq!(
            shader_line(&info.history, "v1.1.12-amd"),
            Some("No shader recompile")
        );
        // From an older install the earlier FULL counts too.
        assert_eq!(
            shader_line(&info.history, "v1.1.7-amd"),
            Some("First launch after updating recompiles all shaders (a few minutes)")
        );
    }

    /// The check and the decision against the live GitHub API for an installed
    /// state read (only read) from the marker file named by
    /// `EMU_LAUNCHER_MARKER`. Run with `--ignored --nocapture`.
    #[test]
    #[ignore = "asks GitHub for larp's releases; reads the marker named by EMU_LAUNCHER_MARKER"]
    fn the_real_decision_for_an_installed_marker() {
        let Some(path) = std::env::var_os("EMU_LAUNCHER_MARKER") else {
            eprintln!("skipped: EMU_LAUNCHER_MARKER is not set");
            return;
        };
        let text = std::fs::read_to_string(&path).expect("the marker");
        let installed: Installed = toml::from_str(&text).expect("a marker");
        println!(
            "INSTALLED tag={} build={:?}",
            installed.tag, installed.build
        );
        let latest = check_latest(installed.build).expect("the latest release");
        println!(
            "LATEST tag={} asset={} size={} history={:?}",
            latest.tag,
            latest.asset_name,
            latest.size,
            latest
                .history
                .iter()
                .map(|n| (n.tag.as_str(), n.shader))
                .collect::<Vec<_>>()
        );
        let action = decide(Some(&installed), &latest, installed.build);
        println!("ACTION {action:?} -> {}", latest.tag);
        println!(
            "SHADER LINE {:?}",
            shader_line(&latest.history, &installed.tag)
        );
    }

    // -- larp v1.2.0: one release, the standard package renamed ------------------------------

    /// The release list as GitHub gives it for v1.2.0 (one release for every
    /// card, six packages) and an older one with the old names.
    fn v12_json() -> String {
        let digest = |c: char| format!("sha256:{}", c.to_string().repeat(64));
        let asset = |name: &str, d: char| {
            format!(
                r#"{{"name":"{name}","size":1000,"browser_download_url":"https://example.invalid/{name}","digest":"{}"}}"#,
                digest(d)
            )
        };
        let v12 = [
            asset("larp-v1.2.0-linux-FULL.zip", '1'),
            asset("larp-v1.2.0-linux-UPDATE.zip", '2'),
            asset("larp-v1.2.0-windows-amd-FULL.zip", '3'),
            asset("larp-v1.2.0-windows-amd-UPDATE.zip", '4'),
            asset("larp-v1.2.0-windows-FULL.zip", '5'),
            asset("larp-v1.2.0-windows-UPDATE.zip", '6'),
        ]
        .join(",");
        let old = [
            asset("larp-v1.1.12-windows-nvidia-FULL.zip", '7'),
            asset("larp-v1.1.12-windows-nvidia-UPDATE.zip", '8'),
        ]
        .join(",");
        format!(
            r#"[{{"tag_name":"v1.2.0","prerelease":false,"draft":false,"body":"","assets":[{v12}]}},
                {{"tag_name":"v1.1.12","prerelease":false,"draft":false,"body":"","assets":[{old}]}}]"#
        )
    }

    #[test]
    fn the_renamed_standard_package_and_the_amd_one_are_both_found_for_v1_2_0() {
        let json = v12_json();
        let standard = pick_release(&json, Flavor::Standard).expect("a release");
        assert_eq!(standard.tag, "v1.2.0");
        assert_eq!(standard.asset_name, "larp-v1.2.0-windows-FULL.zip");
        assert_eq!(standard.sha256, "5".repeat(64));
        let amd = pick_release(&json, Flavor::Amd).expect("a release");
        assert_eq!(amd.tag, "v1.2.0");
        assert_eq!(amd.asset_name, "larp-v1.2.0-windows-amd-FULL.zip");
        assert_eq!(amd.sha256, "3".repeat(64));
        // Both builds' history holds v1.2.0 and the older release (for the
        // standard build, which has the old name there too) only once each.
        assert_eq!(
            standard
                .history
                .iter()
                .map(|n| n.tag.as_str())
                .collect::<Vec<_>>(),
            ["v1.2.0", "v1.1.12"]
        );
    }

    #[test]
    fn an_older_release_with_the_old_name_still_matches_the_standard_build_and_linux_never_does() {
        let older_only = r#"[{"tag_name":"v1.1.12","prerelease":false,"draft":false,"assets":[
            {"name":"larp-v1.1.12-windows-nvidia-full.zip","size":1,"browser_download_url":"u","digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}]}]"#;
        let found = pick_release(older_only, Flavor::Standard).expect("a release");
        assert_eq!(found.asset_name, "larp-v1.1.12-windows-nvidia-full.zip");
        assert_eq!(
            pick_release(older_only, Flavor::Amd),
            Err(ReleaseError::NoRelease(Flavor::Amd))
        );
        // Linux packages and UPDATE zips are no package for either build.
        let linux_only = r#"[{"tag_name":"v1.2.0","prerelease":false,"draft":false,"assets":[
            {"name":"larp-v1.2.0-linux-FULL.zip","size":1,"browser_download_url":"u","digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
            {"name":"larp-v1.2.0-windows-UPDATE.zip","size":1,"browser_download_url":"u","digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
            {"name":"larp-v1.2.0-windows-amd-UPDATE.zip","size":1,"browser_download_url":"u","digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}]}]"#;
        for flavor in [Flavor::Standard, Flavor::Amd] {
            assert_eq!(
                pick_release(linux_only, flavor),
                Err(ReleaseError::NoRelease(flavor))
            );
        }
        // Each build's test of a name on its own.
        assert!(Flavor::Standard.is_full_asset("larp-v1.2.0-windows-FULL.zip"));
        assert!(Flavor::Standard.is_full_asset("LARP-V1.2.0-WINDOWS-NVIDIA-FULL.ZIP"));
        assert!(!Flavor::Standard.is_full_asset("larp-v1.2.0-windows-amd-FULL.zip"));
        assert!(!Flavor::Standard.is_full_asset("larp-v1.2.0-linux-FULL.zip"));
        assert!(Flavor::Amd.is_full_asset("larp-v1.2.0-windows-amd-FULL.zip"));
        assert!(!Flavor::Amd.is_full_asset("larp-v1.2.0-windows-FULL.zip"));
    }

    #[test]
    fn the_new_build_txt_lines_name_the_build() {
        assert_eq!(
            parse_build_txt("LARP v1.2.0 (FULL — Windows AMD (amd-test))"),
            Some(("v1.2.0".to_string(), Flavor::Amd))
        );
        for standard in [
            "LARP v1.2.0 (FULL — Windows (main))",
            "LARP v1.2.0 (FULL — Windows NVIDIA (main))",
            "larp v1.1.12 [NVIDIA] - x",
        ] {
            assert_eq!(
                parse_build_txt(standard).map(|(_, build)| build),
                Some(Flavor::Standard),
                "{standard}"
            );
        }
        // The older forms still read as AMD.
        assert_eq!(
            parse_build_txt("larp v1.1.2 [AMD] - amd-test 3b2e99f").map(|(_, b)| b),
            Some(Flavor::Amd)
        );
        assert_eq!(
            parse_build_txt("larp v1.1.12-amd.2 - x").map(|(_, b)| b),
            Some(Flavor::Amd)
        );
        // A word that merely contains the letters is not the AMD word.
        assert_eq!(
            parse_build_txt("larp v1.2.0 (FULL — Windows Hamdan)").map(|(_, b)| b),
            Some(Flavor::Standard)
        );
    }

    #[test]
    fn v1_2_0_is_an_update_for_an_older_standard_install_and_current_for_an_amd_one() {
        assert_eq!(
            decide(
                Some(&installed("v1.1.12", Flavor::Standard)),
                &latest("v1.2.0", Flavor::Standard),
                Flavor::Standard
            ),
            Action::Update
        );
        assert_eq!(
            decide(
                Some(&installed("v1.2.0", Flavor::Amd)),
                &latest("v1.2.0", Flavor::Amd),
                Flavor::Amd
            ),
            Action::UpToDate
        );
        // An AMD install read from the new BUILD.txt line is current too.
        let (tag, build) =
            parse_build_txt("LARP v1.2.0 (FULL — Windows AMD (amd-test))").expect("parsed");
        assert_eq!(
            decide(
                Some(&installed(&tag, build)),
                &latest("v1.2.0", Flavor::Amd),
                Flavor::Amd
            ),
            Action::UpToDate
        );
    }

    #[test]
    fn the_real_v1_2_0_note_says_the_first_start_recompiles_everything() {
        let note = "> **Shader Cache Impact vs `v1.1.12`: FULL.** The first start after updating recompiles the shader cache once (allow several minutes on the first launch). Later starts are fast again.";
        assert_eq!(parse_shader_cache(note), Some(ShaderCache::Full));
        let history = [
            ReleaseNote {
                tag: "v1.2.0".into(),
                shader: parse_shader_cache(note),
            },
            ReleaseNote {
                tag: "v1.1.12".into(),
                shader: Some(ShaderCache::Full),
            },
        ];
        assert_eq!(
            shader_line(&history, "v1.1.12"),
            Some("First launch after updating recompiles all shaders (a few minutes)")
        );
    }

    /// Both builds' newest release from the live API (read only). Run with
    /// `--ignored --nocapture`.
    #[test]
    #[ignore = "asks GitHub for larp's releases"]
    fn the_real_latest_release_for_both_builds() {
        for flavor in [Flavor::Standard, Flavor::Amd] {
            let latest = check_latest(flavor).expect("the latest release");
            println!(
                "LATEST {:?}: {} asset={} size={} sha256={}",
                flavor, latest.tag, latest.asset_name, latest.size, latest.sha256
            );
        }
    }
}
