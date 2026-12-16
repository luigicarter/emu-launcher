//! Reusable release lookup and atomic installation for third-party
//! compatibility layers hosted on GitHub and Forgejo (`git.gtahub.st`).
//!
//! By default, no release asset is installed unless its SHA-256 is settled from
//! one of:
//! 1. the GitHub asset `digest` (`sha256:...`),
//! 2. a `<asset>.sha256` sidecar asset,
//! 3. a `SHA256SUMS`-style checksum asset, or
//! 4. the release body (`sha256 of <asset>: <hex>` or `<hex>  <asset>`).
//!
//! A port may opt in to `allow_unverified` to accept a mirror release that
//! publishes no SHA-256 at all (downloaded over HTTPS with size verification);
//! verified sources are always preferred first, and conflicting or mismatched
//! checksums are always refused.

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::Receiver;

use serde::{Deserialize, Serialize};

use crate::larp_release::{
    Checksum, Progress, RawAsset, RawRelease, ReleaseError, Stage, agent, compare_versions,
    download_url, find_checksum, get_text_told, io_error, is_pre_release_tag, is_sums_file,
    parse_digest, sha256_file, status_error, told_about, unpack_without, user_agent,
};
use crate::settings::larp_ini::image_is_running;
use crate::vodka_release::{RuntimesOutcome, run_logged_prefixed};

const DOWNLOAD_DIR: &str = ".download";
const STAGING_DIR: &str = ".staging";
const OLD_DIR: &str = ".old";
const NEVER_TOUCHED: [&str; 4] = ["cache", "data", "mods", "logs"];
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// One release listing endpoint (GitHub or Forgejo/Gitea).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceEndpoint {
    pub label: &'static str,
    pub releases_url: &'static str,
    pub accept: &'static str,
    pub is_github: bool,
}

impl SourceEndpoint {
    pub fn told(self, error: ReleaseError) -> ReleaseError {
        if self.is_github {
            error
        } else {
            told_about(self.label, error, ReleaseError::Mirror)
        }
    }
}

/// How an asset inside a release is matched (case-insensitive).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetMatcher {
    Exact(&'static str),
    PrefixSuffix {
        prefix: &'static str,
        suffix: &'static str,
    },
}

impl AssetMatcher {
    pub fn matches(self, name: &str) -> bool {
        let lower = name.to_ascii_lowercase();
        match self {
            AssetMatcher::Exact(want) => lower == want.to_ascii_lowercase(),
            AssetMatcher::PrefixSuffix { prefix, suffix } => {
                lower.starts_with(&prefix.to_ascii_lowercase())
                    && lower.ends_with(&suffix.to_ascii_lowercase())
            }
        }
    }
}

/// How a release asset is laid out on disk when installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageKind {
    /// A `.zip` containing `required_exe` (either at `staging\<required_exe>`
    /// or inside a single top-level directory inside the zip).
    Zip { required_exe: &'static str },
    /// A standalone `.exe` release asset installed directly as `<home>\<exe_name>`.
    SingleExe { exe_name: &'static str },
}

/// Static configuration describing how to fetch, verify, and install a port.
#[derive(Debug, Clone, Copy)]
pub struct PortReleaseConfig {
    pub id: &'static str,
    pub display_name: &'static str,
    pub sources: &'static [SourceEndpoint],
    pub asset: AssetMatcher,
    pub package: PackageKind,
    pub allow_prereleases: bool,
    pub allow_unverified: bool,
    pub marker_name: &'static str,
    pub running_exe_names: &'static [&'static str],
}

/// A release ready to download and install (SHA-256 verified when
/// [`PortRelease::is_verified`] is true).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortRelease {
    pub tag: String,
    pub published: String,
    pub asset_name: String,
    pub download_url: String,
    pub download_size: u64,
    pub sha256: String,
    pub source_label: &'static str,
    pub source_is_github: bool,
}

impl PortRelease {
    /// Returns true when `sha256` holds a 64-character ASCII hex digest.
    pub fn is_verified(&self) -> bool {
        self.sha256.len() == 64 && self.sha256.bytes().all(|b| b.is_ascii_hexdigit())
    }
}

/// A release chosen from a listing whose SHA-256 may still require fetching a
/// sidecar or checksum file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortPicked {
    release: PortRelease,
    source: SourceEndpoint,
    digest: Option<String>,
    sidecar_url: Option<String>,
    sums_url: Option<String>,
    body: Option<String>,
}

enum CompleteError {
    MissingDigest(PortRelease),
    Error(ReleaseError),
}

impl PortPicked {
    pub fn tag(&self) -> &str {
        &self.release.tag
    }

    pub fn source(&self) -> SourceEndpoint {
        self.source
    }

    fn complete_outcome(
        self,
        fetch_text: &dyn Fn(SourceEndpoint, &str) -> Result<String, ReleaseError>,
    ) -> Result<PortRelease, CompleteError> {
        let mut release = self.release;
        if let Some(digest) = self.digest {
            release.sha256 = digest;
            return Ok(release);
        }
        let asset = release.asset_name.clone();
        if let Some(url) = &self.sidecar_url {
            let text = fetch_text(self.source, url).map_err(CompleteError::Error)?;
            return match parse_sidecar_sha256(&text, &asset) {
                Checksum::Found(hash) => {
                    release.sha256 = hash;
                    Ok(release)
                }
                Checksum::Conflict => Err(CompleteError::Error(ReleaseError::NoDigest(asset))),
                Checksum::Nothing => Err(CompleteError::MissingDigest(release)),
            };
        }
        if let Some(url) = &self.sums_url {
            let text = fetch_text(self.source, url).map_err(CompleteError::Error)?;
            return match find_checksum(&text, &asset) {
                Checksum::Found(hash) => {
                    release.sha256 = hash;
                    Ok(release)
                }
                Checksum::Conflict => Err(CompleteError::Error(ReleaseError::NoDigest(asset))),
                Checksum::Nothing => Err(CompleteError::MissingDigest(release)),
            };
        }
        if let Some(body) = &self.body {
            return match extract_body_sha256(body, &asset) {
                Checksum::Found(hash) => {
                    release.sha256 = hash;
                    Ok(release)
                }
                Checksum::Conflict => Err(CompleteError::Error(ReleaseError::NoDigest(asset))),
                Checksum::Nothing => Err(CompleteError::MissingDigest(release)),
            };
        }
        Err(CompleteError::MissingDigest(release))
    }

    /// Settles the asset's SHA-256 strictly using:
    /// 1. asset `digest`,
    /// 2. `<asset>.sha256` sidecar,
    /// 3. `SHA256SUMS` asset, or
    /// 4. release body text (`sha256 of <asset>: <hex>` or `<hex>  <asset>`).
    pub fn complete(
        self,
        fetch_text: &dyn Fn(SourceEndpoint, &str) -> Result<String, ReleaseError>,
    ) -> Result<PortRelease, ReleaseError> {
        self.complete_outcome(fetch_text).map_err(|error| match error {
            CompleteError::MissingDigest(release) => ReleaseError::NoDigest(release.asset_name),
            CompleteError::Error(error) => error,
        })
    }
}

fn parse_hex_64(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches(|c: char| matches!(c, '`' | '"' | '\''));
    (trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| trimmed.to_ascii_lowercase())
}

fn parse_sidecar_sha256(text: &str, asset_name: &str) -> Checksum {
    if let Some(hash) = parse_hex_64(text) {
        return Checksum::Found(hash);
    }
    find_checksum(text, asset_name)
}

/// Extracts a SHA-256 for `asset_name` from release notes: either
/// `sha256 of <asset_name>: <64-hex>` (case-insensitive) or standard
/// `<64-hex>  <asset_name>` lines. Any disagreement returns `Checksum::Conflict`.
pub(crate) fn extract_body_sha256(body: &str, asset_name: &str) -> Checksum {
    let mut found: BTreeSet<String> = BTreeSet::new();

    match find_checksum(body, asset_name) {
        Checksum::Found(hash) => {
            found.insert(hash);
        }
        Checksum::Conflict => return Checksum::Conflict,
        Checksum::Nothing => {}
    }

    for line in body.lines() {
        let cleaned = line.trim().trim_start_matches(['-', '*', '>', ' ']);
        let lower = cleaned.to_ascii_lowercase();
        let Some(pos) = lower.find("sha256 of ") else {
            continue;
        };
        let rest = &cleaned[pos + "sha256 of ".len()..];
        let Some((target, hash_part)) = rest.split_once(':') else {
            continue;
        };
        let target = target.trim().trim_matches(|c: char| matches!(c, '`' | '"' | '\''));
        if target.eq_ignore_ascii_case(asset_name)
            && let Some(hash) = hash_part
                .split_whitespace()
                .next()
                .and_then(parse_hex_64)
        {
            found.insert(hash);
        }
    }

    match found.len() {
        0 => Checksum::Nothing,
        1 => Checksum::Found(found.into_iter().next().unwrap_or_default()),
        _ => Checksum::Conflict,
    }
}

/// Picks the newest matching release: compares ISO-8601 `published_at` first
/// when both entries provide distinct timestamps (e.g. repos that switched from
/// date-prefixed tags to short `amd-4.7.1` tags), falling back to version tag
/// ordering otherwise.
fn release_newer(candidate: &RawRelease, held: &RawRelease) -> bool {
    let cand_pub = candidate.published_at.as_deref().unwrap_or("").trim();
    let held_pub = held.published_at.as_deref().unwrap_or("").trim();
    if !cand_pub.is_empty() && !held_pub.is_empty() && cand_pub != held_pub {
        return cand_pub > held_pub;
    }
    compare_versions(&candidate.tag_name, &held.tag_name) == Ordering::Greater
}

/// Picks the newest matching release from `json` for `source`.
pub fn pick_from(
    config: &PortReleaseConfig,
    source: SourceEndpoint,
    json: &str,
) -> Result<PortPicked, ReleaseError> {
    let releases: Vec<RawRelease> = serde_json::from_str(json)
        .map_err(|error| source.told(ReleaseError::Parse(error.to_string())))?;
    let mut best: Option<(&RawRelease, &RawAsset)> = None;
    for release in &releases {
        if release.draft || release.tag_name.trim().is_empty() {
            continue;
        }
        if !config.allow_prereleases
            && (release.prerelease || is_pre_release_tag(&release.tag_name))
        {
            continue;
        }
        let Some(asset) = release
            .assets
            .iter()
            .find(|asset| {
                config.asset.matches(&asset.name) && !asset.browser_download_url.is_empty()
            })
        else {
            continue;
        };
        if best.is_none_or(|(held, _)| release_newer(release, held)) {
            best = Some((release, asset));
        }
    }
    let (release, asset) =
        best.ok_or_else(|| ReleaseError::NoPortRelease(config.display_name.to_string()))?;
    let sidecar_name = format!("{}.sha256", asset.name);
    let sidecar_url = release
        .assets
        .iter()
        .find(|cand| {
            cand.name.eq_ignore_ascii_case(&sidecar_name) && !cand.browser_download_url.is_empty()
        })
        .map(|cand| cand.browser_download_url.clone());
    let sums_url = release
        .assets
        .iter()
        .find(|cand| is_sums_file(&cand.name) && !cand.browser_download_url.is_empty())
        .map(|cand| cand.browser_download_url.clone());

    Ok(PortPicked {
        release: PortRelease {
            tag: release.tag_name.clone(),
            published: release.published_at.clone().unwrap_or_default(),
            asset_name: asset.name.clone(),
            download_url: asset.browser_download_url.clone(),
            download_size: asset.size,
            sha256: String::new(),
            source_label: source.label,
            source_is_github: source.is_github,
        },
        source,
        digest: asset.digest.as_deref().and_then(parse_digest),
        sidecar_url,
        sums_url,
        body: release.body.clone(),
    })
}

/// Picks the newest usable release from the given `(endpoint, json)` slices in
/// source priority order.
pub fn pick_latest(
    config: &PortReleaseConfig,
    listings: &[(SourceEndpoint, Option<&str>)],
) -> Result<PortPicked, ReleaseError> {
    let mut first_error = None;
    for &(source, json) in listings {
        let Some(json) = json else { continue };
        match pick_from(config, source, json) {
            Ok(picked) => return Ok(picked),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    Err(first_error
        .unwrap_or_else(|| ReleaseError::Network("no release list could be read".to_string())))
}

/// Resolves the newest checksum-verified release across `config.sources`,
/// falling back to the next source whenever a listing fetch, pick, or checksum
/// settlement fails. When `config.allow_unverified` is enabled and no source
/// yields a verified release, returns the first release that lacked any
/// published SHA-256 (conflicts and fetch errors are never downgraded).
pub fn latest_with(
    config: &PortReleaseConfig,
    fetch_listing: &dyn Fn(SourceEndpoint) -> Result<String, ReleaseError>,
    fetch_text: &dyn Fn(SourceEndpoint, &str) -> Result<String, ReleaseError>,
) -> Result<PortRelease, ReleaseError> {
    let mut first_error = None;
    let mut unverified = None;
    for &source in config.sources {
        let picked = match fetch_listing(source).and_then(|json| pick_from(config, source, &json)) {
            Ok(picked) => picked,
            Err(error) => {
                first_error.get_or_insert(error);
                continue;
            }
        };
        match picked.complete_outcome(fetch_text) {
            Ok(release) => return Ok(release),
            Err(CompleteError::MissingDigest(release)) => {
                first_error.get_or_insert_with(|| ReleaseError::NoDigest(release.asset_name.clone()));
                if config.allow_unverified {
                    unverified.get_or_insert(release);
                }
            }
            Err(CompleteError::Error(error)) => {
                first_error.get_or_insert(error);
            }
        }
    }
    if let Some(release) = unverified {
        return Ok(release);
    }
    Err(first_error
        .unwrap_or_else(|| ReleaseError::Network("no release sources configured".to_string())))
}

fn fetch_listing_http(source: SourceEndpoint) -> Result<String, ReleaseError> {
    get_text_told(source.releases_url, source.accept, &|error| {
        source.told(error)
    })
}

fn fetch_text_http(source: SourceEndpoint, url: &str) -> Result<String, ReleaseError> {
    get_text_told(url, "*/*", &|error| source.told(error))
}

/// Fetches the newest checksum-verified release from the network.
pub fn check_latest(config: &PortReleaseConfig) -> Result<PortRelease, ReleaseError> {
    latest_with(config, &fetch_listing_http, &fetch_text_http)
}

// ---------------------------------------------------------------------------
// Installed state, running check, and user-facing errors.

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortInstalled {
    pub tag: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub installed_at: u64,
    #[serde(default)]
    pub published: String,
}

pub fn read_installed(config: &PortReleaseConfig, home: &Path) -> Option<PortInstalled> {
    let text = std::fs::read_to_string(home.join(config.marker_name)).ok()?;
    toml::from_str(&text).ok()
}

fn marker_text(installed: &PortInstalled) -> Result<String, ReleaseError> {
    toml::to_string(installed).map_err(|error| ReleaseError::Io(error.to_string()))
}

pub fn write_marker(
    config: &PortReleaseConfig,
    home: &Path,
    installed: &PortInstalled,
) -> Result<(), ReleaseError> {
    std::fs::write(home.join(config.marker_name), marker_text(installed)?)
        .map_err(|error| io_error("writing the install marker", error))
}

pub fn identity(config: &PortReleaseConfig, home: &Path) -> String {
    match read_installed(config, home) {
        Some(installed) => format!("{} {}", config.id, installed.tag),
        None => config.id.to_string(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortAction {
    Install,
    Update,
    UpToDate,
}

pub fn decide(installed: Option<&PortInstalled>, latest: &PortRelease) -> PortAction {
    match installed {
        None => PortAction::Install,
        Some(installed) if installed.tag == latest.tag => PortAction::UpToDate,
        Some(installed)
            if !installed.published.trim().is_empty()
                && !latest.published.trim().is_empty()
                && installed.published.trim() != latest.published.trim() =>
        {
            if latest.published.trim() > installed.published.trim() {
                PortAction::Update
            } else {
                PortAction::UpToDate
            }
        }
        Some(installed) => {
            if compare_versions(&latest.tag, &installed.tag) == Ordering::Greater {
                PortAction::Update
            } else {
                PortAction::UpToDate
            }
        }
    }
}

/// Whether any executable for this port is running from `home` (either
/// `<home>\<exe>` or `<home>\bin\<exe>`).
pub fn port_running_in(
    config: &PortReleaseConfig,
    home: &Path,
    running_images: &[PathBuf],
) -> bool {
    config.running_exe_names.iter().any(|name| {
        image_is_running(&home.join(name), running_images)
            || image_is_running(&home.join("bin").join(name), running_images)
    })
}

pub fn calm_error(config: &PortReleaseConfig, error: &ReleaseError) -> String {
    match error {
        ReleaseError::Network(_)
        | ReleaseError::RateLimited(_)
        | ReleaseError::Http(_)
        | ReleaseError::Parse(_)
        | ReleaseError::Remote { .. }
        | ReleaseError::Mirror(_) => {
            "Couldn't reach GitHub or git.gtahub.st; try again later.".to_string()
        }
        ReleaseError::NoPortRelease(_) => format!(
            "No {} release is available right now; try again later.",
            config.display_name
        ),
        ReleaseError::PortRunning(_) => format!(
            "{} is running: close the game first, then try again.",
            config.display_name
        ),
        ReleaseError::NoDigest(_) => {
            "The release lists no SHA-256 to check the download against, so nothing was installed."
                .to_string()
        }
        ReleaseError::DigestMismatch { .. } => {
            "The download did not match its SHA-256, so nothing was installed; try again."
                .to_string()
        }
        ReleaseError::BadZip(_) | ReleaseError::MissingExe(_) => format!(
            "The download is not a usable {} package, so nothing was changed.",
            config.display_name
        ),
        ReleaseError::Cancelled => "Cancelled; nothing was changed.".to_string(),
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Atomic installer (zip package or single executable).

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PortReport {
    pub files: usize,
    pub entries: Vec<String>,
}

fn is_reserved(marker_name: &str, name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let marker_lower = marker_name.to_ascii_lowercase();
    [DOWNLOAD_DIR, STAGING_DIR, OLD_DIR, marker_lower.as_str()]
        .iter()
        .any(|reserved| lower == *reserved || lower == format!("{reserved}.new"))
}

fn is_never_touched(name: &str) -> bool {
    NEVER_TOUCHED
        .iter()
        .any(|kept| name.eq_ignore_ascii_case(kept))
}

fn remove_any(path: &Path) -> std::io::Result<()> {
    if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

fn relative_from_slash_or_backslash(rel: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for part in rel.split(['\\', '/']).filter(|part| !part.is_empty()) {
        out.push(part);
    }
    out
}

/// Finds the unpacked package root inside `staging`: `staging` directly if
/// `required_exe` exists there, else a single top-level directory inside
/// `staging` containing `required_exe`.
fn resolve_zip_root(staging: &Path, required_exe: &str) -> Result<PathBuf, ReleaseError> {
    let req = relative_from_slash_or_backslash(required_exe);
    if staging.join(&req).is_file() {
        return Ok(staging.to_path_buf());
    }
    let entries: Vec<_> = std::fs::read_dir(staging)
        .map_err(|error| io_error("reading the unpacked package", error))?
        .filter_map(Result::ok)
        .collect();
    if entries.len() == 1
        && entries[0].file_type().is_ok_and(|kind| kind.is_dir())
        && entries[0].path().join(&req).is_file()
    {
        return Ok(entries[0].path());
    }
    Err(ReleaseError::MissingExe(required_exe.to_string()))
}

struct Swapped {
    name: String,
    had_old: bool,
    placed: bool,
}

fn replace_entries(
    source_root: &Path,
    old: &Path,
    home: &Path,
    marker_name: &str,
    marker_text: &str,
    rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<Vec<String>, ReleaseError> {
    let mut names: Vec<String> = std::fs::read_dir(source_root)
        .map_err(|error| io_error("reading the package", error))?
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !is_never_touched(name))
        .collect();
    names.sort();
    std::fs::create_dir_all(old).map_err(|error| io_error("making the old folder", error))?;
    let marker = home.join(marker_name);
    let marker_new = home.join(format!("{marker_name}.new"));
    std::fs::write(&marker_new, marker_text)
        .map_err(|error| io_error("writing the install marker", error))?;
    let mut done: Vec<Swapped> = Vec::new();
    let result = (|| -> Result<(), ReleaseError> {
        for name in &names {
            let target = home.join(name);
            let had_old = target.symlink_metadata().is_ok();
            if had_old {
                rename(&target, &old.join(name))
                    .map_err(|error| io_error(&format!("moving the old {name} aside"), error))?;
            }
            done.push(Swapped {
                name: name.clone(),
                had_old,
                placed: false,
            });
            rename(&source_root.join(name), &target)
                .map_err(|error| io_error(&format!("putting the new {name} in place"), error))?;
            if let Some(last) = done.last_mut() {
                last.placed = true;
            }
        }
        rename(&marker_new, &marker)
            .map_err(|error| io_error("putting the install marker in place", error))
    })();
    match result {
        Ok(()) => {
            let _ = std::fs::remove_dir_all(old);
            Ok(names)
        }
        Err(error) => {
            let mut stuck = false;
            for swapped in done.iter().rev() {
                let target = home.join(&swapped.name);
                if swapped.placed && remove_any(&target).is_err() {
                    stuck = true;
                }
                if swapped.had_old && rename(&old.join(&swapped.name), &target).is_err() {
                    stuck = true;
                }
            }
            let _ = std::fs::remove_file(&marker_new);
            if stuck {
                return Err(ReleaseError::Io(format!(
                    "{error}; the previous files could not all be put back, they are in {}",
                    old.display()
                )));
            }
            let _ = std::fs::remove_dir_all(old);
            Err(error)
        }
    }
}

/// Installs a verified local asset (`zip` or standalone `.exe`) into `home`
/// using `rename` for atomic swap + rollback.
pub fn install_file_with(
    config: &PortReleaseConfig,
    file_path: &Path,
    release: &PortRelease,
    home: &Path,
    running_images: &[PathBuf],
    progress: &Progress,
    rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<PortReport, ReleaseError> {
    if port_running_in(config, home, running_images) {
        return Err(ReleaseError::PortRunning(config.display_name.to_string()));
    }
    let got = if release.sha256.is_empty() {
        if !config.allow_unverified {
            return Err(ReleaseError::NoDigest(release.asset_name.clone()));
        }
        sha256_file(file_path)?
    } else {
        if !release.is_verified() {
            return Err(ReleaseError::NoDigest(release.asset_name.clone()));
        }
        progress.set_stage(Stage::Verifying);
        let got = sha256_file(file_path)?;
        if !got.eq_ignore_ascii_case(&release.sha256) {
            return Err(ReleaseError::DigestMismatch {
                expected: release.sha256.to_lowercase(),
                got,
            });
        }
        got
    };
    std::fs::create_dir_all(home).map_err(|error| io_error("making the install folder", error))?;
    let staging = home.join(STAGING_DIR);
    let old = home.join(OLD_DIR);
    let _ = std::fs::remove_dir_all(&staging);
    let _ = std::fs::remove_dir_all(&old);
    std::fs::create_dir_all(&staging)
        .map_err(|error| io_error("making the staging folder", error))?;
    let installed = PortInstalled {
        tag: release.tag.clone(),
        sha256: got,
        installed_at: crate::larp_update::unix_now(),
        published: release.published.clone(),
    };
    let result = (|| {
        let (files, source_root) = match config.package {
            PackageKind::Zip { required_exe } => {
                let files = unpack_without(file_path, &staging, progress, None)?;
                let root = resolve_zip_root(&staging, required_exe)?;
                (files, root)
            }
            PackageKind::SingleExe { exe_name } => {
                progress.set_stage(Stage::Unpacking);
                std::fs::copy(file_path, staging.join(exe_name))
                    .map_err(|error| io_error("staging the executable", error))?;
                (1, staging.clone())
            }
        };
        let reserved = std::fs::read_dir(&source_root)
            .map_err(|error| io_error("reading the package", error))?
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .find(|name| is_reserved(config.marker_name, name));
        if let Some(name) = reserved {
            return Err(ReleaseError::BadZip(format!("unsafe path {name:?}")));
        }
        if progress.is_cancelled() {
            return Err(ReleaseError::Cancelled);
        }
        let entries = replace_entries(
            &source_root,
            &old,
            home,
            config.marker_name,
            &marker_text(&installed)?,
            rename,
        )?;
        Ok(PortReport { files, entries })
    })();
    let _ = std::fs::remove_dir_all(&staging);
    result
}

/// Installs a verified local asset into `home`.
pub fn install_file(
    config: &PortReleaseConfig,
    file_path: &Path,
    release: &PortRelease,
    home: &Path,
    running_images: &[PathBuf],
    progress: &Progress,
) -> Result<PortReport, ReleaseError> {
    install_file_with(
        config,
        file_path,
        release,
        home,
        running_images,
        progress,
        &|from, to| std::fs::rename(from, to),
    )
}

/// Downloads an HTTPS-only asset when a mirror publishes no SHA-256, enforcing
/// HTTPS before connecting and after redirects, streaming to `<dest>.part`,
/// and checking `expected_size` when non-zero before renaming to `dest`.
fn download_unverified_url(
    url: &str,
    expected_size: u64,
    dest: &Path,
    progress: &Progress,
    told: &dyn Fn(ReleaseError) -> ReleaseError,
) -> Result<(), ReleaseError> {
    use std::io::{Read, Write};
    use std::time::Duration;
    use ureq::ResponseExt;

    if !url.starts_with("https://") {
        return Err(told(ReleaseError::Network(
            "refusing non-HTTPS unverified download".into(),
        )));
    }
    let agent = agent(Duration::from_secs(60 * 60));
    let mut response = agent
        .get(url)
        .header("User-Agent", user_agent())
        .call()
        .map_err(|error| told(ReleaseError::Network(error.to_string())))?;
    if response.get_uri().scheme_str() != Some("https") {
        return Err(told(ReleaseError::Network(
            "refusing non-HTTPS redirect for unverified download".into(),
        )));
    }
    let code = response.status().as_u16();
    if code != 200 {
        return Err(told(status_error(code, None)));
    }
    let total = response
        .headers()
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
        .unwrap_or(expected_size);
    let mut part = dest.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir).map_err(|e| io_error("making the downloads folder", e))?;
    }
    progress.set_stage(Stage::Downloading);
    progress.set_total(total);
    let mut reader = response.body_mut().as_reader();
    let result = (|| {
        let mut file =
            std::fs::File::create(&part).map_err(|e| io_error("creating the download", e))?;
        let mut buffer = vec![0u8; 64 * 1024];
        let mut written: u64 = 0;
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
            written += read as u64;
            progress.add_done(read as u64);
        }
        if expected_size > 0 && written != expected_size {
            return Err(ReleaseError::Network(format!(
                "incomplete download ({written} of {expected_size} bytes)"
            )));
        }
        file.sync_all()
            .map_err(|e| io_error("writing the download", e))?;
        Ok(())
    })();
    match result {
        Ok(()) => {
            let _ = std::fs::remove_file(dest);
            std::fs::rename(&part, dest).map_err(|e| io_error("finishing the download", e))
        }
        Err(error) => {
            let _ = std::fs::remove_file(&part);
            Err(told(error))
        }
    }
}

/// Downloads `release`'s asset into `<home>\.download`, verifies its SHA-256
/// (or HTTPS + size when `config.allow_unverified` and `release.sha256` is
/// empty), and installs it atomically into `home`.
pub fn install(
    config: &PortReleaseConfig,
    release: &PortRelease,
    home: &Path,
    running_images: &[PathBuf],
    progress: &Progress,
) -> Result<PortReport, ReleaseError> {
    if port_running_in(config, home, running_images) {
        return Err(ReleaseError::PortRunning(config.display_name.to_string()));
    }
    let allow_empty = config.allow_unverified && release.sha256.is_empty();
    if !release.is_verified() && !allow_empty {
        return Err(ReleaseError::NoDigest(release.asset_name.clone()));
    }
    let home_existed = home.is_dir();
    let downloads = home.join(DOWNLOAD_DIR);
    let file = downloads.join(&release.asset_name);
    let _ = std::fs::remove_dir_all(&downloads);
    let endpoint = SourceEndpoint {
        label: release.source_label,
        releases_url: "",
        accept: "*/*",
        is_github: release.source_is_github,
    };
    let told = |error| endpoint.told(error);
    let download = if allow_empty {
        download_unverified_url(
            &release.download_url,
            release.download_size,
            &file,
            progress,
            &told,
        )
    } else {
        download_url(
            &release.download_url,
            release.download_size,
            &release.sha256,
            &file,
            progress,
            &told,
        )
    };
    let result =
        download.and_then(|()| install_file(config, &file, release, home, running_images, progress));
    let _ = std::fs::remove_dir_all(&downloads);
    if result.is_err() && !home_existed {
        let _ = std::fs::remove_dir(home);
    }
    result
}

// ---------------------------------------------------------------------------
// Logged setup command runner.

/// Runs `program` with `args` in `cwd` on a background thread (`CREATE_NO_WINDOW`),
/// capturing stdout and stderr into `<logs_dir>\<log_prefix>-<timestamp>.log`.
pub fn run_setup_command(
    program: &Path,
    args: &[&str],
    cwd: &Path,
    logs_dir: PathBuf,
    log_prefix: &'static str,
) -> Receiver<RuntimesOutcome> {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    run_logged_prefixed(command, logs_dir, log_prefix)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::fs::File;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    const HASH_A: &str = "1111111111111111111111111111111111111111111111111111111111111111";
    const HASH_B: &str = "2222222222222222222222222222222222222222222222222222222222222222";

    const GH_SOURCE: SourceEndpoint = SourceEndpoint {
        label: "GitHub",
        releases_url: "https://api.github.com/repos/example/port/releases",
        accept: "application/vnd.github+json",
        is_github: true,
    };

    const GTAHUB_SOURCE: SourceEndpoint = SourceEndpoint {
        label: "git.gtahub.st",
        releases_url: "https://git.gtahub.st/api/v1/repos/example/port/releases",
        accept: "application/json",
        is_github: false,
    };

    const ZIP_CFG: PortReleaseConfig = PortReleaseConfig {
        id: "larp-amd",
        display_name: "LARP-AMD",
        sources: &[GH_SOURCE, GTAHUB_SOURCE],
        asset: AssetMatcher::PrefixSuffix {
            prefix: "larp-amd-",
            suffix: ".zip",
        },
        package: PackageKind::Zip {
            required_exe: "bin\\larp.exe",
        },
        allow_prereleases: false,
        allow_unverified: false,
        marker_name: ".emu-launcher-larp-amd.toml",
        running_exe_names: &["larp.exe"],
    };

    const EXE_CFG: PortReleaseConfig = PortReleaseConfig {
        id: "darner",
        display_name: "Darner",
        sources: &[GTAHUB_SOURCE, GH_SOURCE],
        asset: AssetMatcher::Exact("darner.exe"),
        package: PackageKind::SingleExe {
            exe_name: "darner.exe",
        },
        allow_prereleases: false,
        allow_unverified: false,
        marker_name: ".emu-launcher-darner.toml",
        running_exe_names: &["darner.exe"],
    };

    fn make_zip(dir: &Path, name: &str, files: &[(&str, &str)]) -> PathBuf {
        let path = dir.join(name);
        let file = File::create(&path).expect("zip file");
        let mut zip = zip::ZipWriter::new(file);
        let opt = SimpleFileOptions::default();
        for (entry, contents) in files {
            zip.start_file(*entry, opt).expect("start entry");
            zip.write_all(contents.as_bytes()).expect("write entry");
        }
        zip.finish().expect("finish zip");
        path
    }

    fn release_for(asset_name: &str, file: &Path, tag: &str) -> PortRelease {
        PortRelease {
            tag: tag.to_string(),
            published: "2026-12-12T18:00:00Z".to_string(),
            asset_name: asset_name.to_string(),
            download_url: "https://example.invalid/asset".to_string(),
            download_size: std::fs::metadata(file).expect("meta").len(),
            sha256: sha256_file(file).expect("sha256"),
            source_label: "GitHub",
            source_is_github: true,
        }
    }

    fn tree(dir: &Path) -> Vec<(String, String)> {
        fn walk(root: &Path, cur: &Path, out: &mut Vec<(String, String)>) {
            let Ok(entries) = std::fs::read_dir(cur) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(root, &path, out);
                } else {
                    let rel = path
                        .strip_prefix(root)
                        .expect("rel")
                        .to_string_lossy()
                        .replace('\\', "/");
                    let text = std::fs::read_to_string(&path).unwrap_or_default();
                    out.push((rel, text));
                }
            }
        }
        let mut out = Vec::new();
        walk(dir, dir, &mut out);
        out.sort();
        out
    }

    #[test]
    fn picks_newest_stable_ignores_drafts_and_prereleases_unless_enabled() {
        let json = format!(
            r#"[
                {{"tag_name":"v1.3.0-rc.1","prerelease":true,"draft":false,"published_at":"2026-12-12T00:00:00Z","assets":[{{"name":"larp-amd-1.3.0-rc.1.zip","size":10,"browser_download_url":"https://gh/rc.zip","digest":"sha256:{HASH_B}"}}]}},
                {{"tag_name":"v1.4.0","prerelease":false,"draft":true,"assets":[{{"name":"larp-amd-1.4.0.zip","size":10,"browser_download_url":"https://gh/draft.zip","digest":"sha256:{HASH_B}"}}]}},
                {{"tag_name":"amd-4.6.1","prerelease":false,"draft":false,"assets":[{{"name":"larp-amd-4.6.1.zip","size":10,"browser_download_url":"https://gh/461.zip","digest":"sha256:{HASH_A}"}}]}},
                {{"tag_name":"amd-4.7","prerelease":false,"draft":false,"assets":[{{"name":"larp-amd-4.7.zip","size":20,"browser_download_url":"https://gh/47.zip","digest":"sha256:{HASH_B}"}}]}}
            ]"#
        );
        let picked = pick_from(&ZIP_CFG, GH_SOURCE, &json).expect("picked");
        let settled = picked
            .complete(&|_, _| panic!("digest should settle without network"))
            .expect("settled");
        assert_eq!(settled.tag, "amd-4.7");
        assert_eq!(settled.sha256, HASH_B);

        // Pre-release opt-in picks a higher pre-release tag.
        let mut pre_cfg = EXE_CFG;
        pre_cfg.asset = AssetMatcher::Exact("MiniXS.exe");
        pre_cfg.allow_prereleases = true;
        let pre_json = format!(
            r#"[
                {{"tag_name":"v2.1.0","prerelease":false,"assets":[{{"name":"MiniXS.exe","size":10,"browser_download_url":"https://gh/210.exe","digest":"sha256:{HASH_A}"}}]}},
                {{"tag_name":"v2.2.0-rc.2","prerelease":true,"assets":[{{"name":"MiniXS.exe","size":10,"browser_download_url":"https://gh/220rc2.exe","digest":"sha256:{HASH_B}"}}]}}
            ]"#
        );
        let picked_pre = pick_from(&pre_cfg, GH_SOURCE, &pre_json).expect("picked pre");
        assert_eq!(picked_pre.tag(), "v2.2.0-rc.2");

        // Published timestamp resolves tag-format transitions (v2026... -> amd-4.7.1).
        let transition_json = format!(
            r#"[
                {{"tag_name":"v2026.12.06-amd-4.5.1","published_at":"2026-12-06T22:13:37Z","assets":[{{"name":"larp-amd-4.5.1.zip","size":10,"browser_download_url":"https://gh/451.zip","digest":"sha256:{HASH_A}"}}]}},
                {{"tag_name":"amd-4.7.1","published_at":"2026-12-12T20:42:44Z","assets":[{{"name":"larp-amd-4.7.1.zip","size":10,"browser_download_url":"https://gh/471.zip","digest":"sha256:{HASH_B}"}}]}}
            ]"#
        );
        let picked_transition = pick_from(&ZIP_CFG, GH_SOURCE, &transition_json).expect("transition");
        assert_eq!(picked_transition.tag(), "amd-4.7.1");
    }

    #[test]
    fn settles_sha256_via_sidecar_sums_and_body_and_rejects_missing_or_conflicting() {
        // 1. Sidecar <asset>.sha256 (plain 64-hex)
        let json_sidecar = r#"[{
            "tag_name":"v2.2.0-rc.2","prerelease":true,"assets":[
                {"name":"MiniXS.exe","size":100,"browser_download_url":"https://gtahub/MiniXS.exe"},
                {"name":"MiniXS.exe.sha256","size":65,"browser_download_url":"https://gtahub/MiniXS.exe.sha256"}
            ]
        }]"#;
        let mut cfg = EXE_CFG;
        cfg.asset = AssetMatcher::Exact("MiniXS.exe");
        cfg.allow_prereleases = true;
        let picked = pick_from(&cfg, GTAHUB_SOURCE, json_sidecar).expect("picked");
        let settled = picked
            .complete(&|_, url| {
                assert!(url.ends_with(".sha256"));
                Ok(format!("{HASH_A}\n"))
            })
            .expect("sidecar settled");
        assert_eq!(settled.sha256, HASH_A);

        // 2. SHA256SUMS.txt
        let json_sums = r#"[{
            "tag_name":"amd-4.7","assets":[
                {"name":"larp-amd-4.7.zip","size":100,"browser_download_url":"https://gtahub/47.zip"},
                {"name":"SHA256SUMS.txt","size":100,"browser_download_url":"https://gtahub/SHA256SUMS.txt"}
            ]
        }]"#;
        let settled = pick_from(&ZIP_CFG, GTAHUB_SOURCE, json_sums)
            .expect("picked")
            .complete(&|_, _| Ok(format!("{HASH_B}  larp-amd-4.7.zip\n")))
            .expect("sums settled");
        assert_eq!(settled.sha256, HASH_B);

        // 3. Release body (`sha256 of darner.exe: <hex>`)
        let json_body = format!(
            r#"[{{
                "tag_name":"v2026.12.12.03",
                "body":"Release notes\n- sha256 of `darner.exe`: `{HASH_A}`\n",
                "assets":[{{"name":"darner.exe","size":100,"browser_download_url":"https://gtahub/darner.exe"}}]
            }}]"#
        );
        let settled = pick_from(&EXE_CFG, GTAHUB_SOURCE, &json_body)
            .expect("picked")
            .complete(&|_, _| panic!("no fetch needed"))
            .expect("body settled");
        assert_eq!(settled.sha256, HASH_A);

        // 4. Conflicting hashes in body are rejected.
        let json_conflict = format!(
            r#"[{{
                "tag_name":"v2026.12.12.03",
                "body":"sha256 of darner.exe: {HASH_A}\nsha256 of darner.exe: {HASH_B}\n",
                "assets":[{{"name":"darner.exe","size":100,"browser_download_url":"https://gtahub/darner.exe"}}]
            }}]"#
        );
        let err = pick_from(&EXE_CFG, GTAHUB_SOURCE, &json_conflict)
            .expect("picked")
            .complete(&|_, _| Ok(String::new()))
            .expect_err("conflict rejected");
        assert_eq!(err, ReleaseError::NoDigest("darner.exe".into()));

        // 5. No digest/sidecar/sums/body hash is rejected.
        let json_none = r#"[{
            "tag_name":"v2026.12.12.03",
            "body":"No checksum here.",
            "assets":[{"name":"darner.exe","size":100,"browser_download_url":"https://gtahub/darner.exe"}]
        }]"#;
        let err = pick_from(&EXE_CFG, GTAHUB_SOURCE, json_none)
            .expect("picked")
            .complete(&|_, _| Ok(String::new()))
            .expect_err("missing rejected");
        assert_eq!(err, ReleaseError::NoDigest("darner.exe".into()));
    }

    #[test]
    fn latest_with_falls_back_across_sources_and_keeps_first_error_when_all_fail() {
        let ok_gh = format!(
            r#"[{{"tag_name":"amd-4.7","assets":[{{"name":"larp-amd-4.7.zip","size":10,"browser_download_url":"https://gh/47.zip","digest":"sha256:{HASH_A}"}}]}}]"#
        );
        let no_digest_gtahub = r#"[{"tag_name":"amd-4.7","assets":[{"name":"larp-amd-4.7.zip","size":10,"browser_download_url":"https://gtahub/47.zip"}]}]"#;

        // First source (GH) fails network -> falls back to gtahub (if gtahub has hash).
        let gtahub_with_body = format!(
            r#"[{{"tag_name":"amd-4.7","body":"sha256 of larp-amd-4.7.zip: {HASH_B}","assets":[{{"name":"larp-amd-4.7.zip","size":10,"browser_download_url":"https://gtahub/47.zip"}}]}}]"#
        );
        let rel = latest_with(
            &ZIP_CFG,
            &|src| {
                if src.is_github {
                    Err(ReleaseError::Network("timeout".into()))
                } else {
                    Ok(gtahub_with_body.clone())
                }
            },
            &|_, _| Ok(String::new()),
        )
        .expect("fallback succeeded");
        assert_eq!(rel.source_label, "git.gtahub.st");
        assert_eq!(rel.sha256, HASH_B);

        // First source (GH) succeeds -> second source is not needed.
        let rel2 = latest_with(
            &ZIP_CFG,
            &|src| {
                if src.is_github {
                    Ok(ok_gh.clone())
                } else {
                    Err(ReleaseError::Mirror("down".into()))
                }
            },
            &|_, _| Ok(String::new()),
        )
        .expect("primary succeeded");
        assert_eq!(rel2.source_label, "GitHub");

        // All fail -> first source's error is returned.
        let err = latest_with(
            &ZIP_CFG,
            &|src| {
                if src.is_github {
                    Err(ReleaseError::RateLimited("403".into()))
                } else {
                    Ok(no_digest_gtahub.to_string())
                }
            },
            &|_, _| Ok(String::new()),
        )
        .expect_err("both failed");
        assert!(matches!(err, ReleaseError::RateLimited(_)), "{err:?}");
    }

    #[test]
    fn install_zip_supports_flat_and_nested_packages_and_preserves_never_touched() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        for (rel, txt) in [
            ("cache/old.bin", "cached"),
            ("data/7952987A/settings.ini", "user ini"),
            ("mods/cool.asi", "mod"),
            ("logs/run.log", "log"),
        ] {
            let p = home.join(rel);
            std::fs::create_dir_all(p.parent().expect("p")).expect("mkdir");
            std::fs::write(p, txt).expect("write");
        }

        // Nested single-folder zip (e.g. `larp-amd-4.7/bin/larp.exe`) + forbidden `data/` entry.
        let zip = make_zip(
            dir.path(),
            "larp-amd-4.7.zip",
            &[
                ("larp-amd-4.7/bin/larp.exe", "MZ larp"),
                ("larp-amd-4.7/launcher.cmd", "@echo off"),
                ("larp-amd-4.7/data/7952987A/settings.ini", "do not overwrite"),
            ],
        );
        let rel = release_for("larp-amd-4.7.zip", &zip, "amd-4.7");
        let report =
            install_file(&ZIP_CFG, &zip, &rel, &home, &[], &Progress::default()).expect("installed");
        assert_eq!(report.entries, ["bin", "launcher.cmd"]);
        assert_eq!(
            std::fs::read_to_string(home.join("bin").join("larp.exe")).expect("exe"),
            "MZ larp"
        );
        assert_eq!(
            std::fs::read_to_string(home.join("data/7952987A/settings.ini")).expect("kept"),
            "user ini"
        );
        assert_eq!(
            std::fs::read_to_string(home.join("cache/old.bin")).expect("kept"),
            "cached"
        );
        assert_eq!(
            read_installed(&ZIP_CFG, &home).expect("marker").tag,
            "amd-4.7"
        );

        // Running exe refuses install.
        let err = install_file(
            &ZIP_CFG,
            &zip,
            &rel,
            &home,
            &[home.join("bin").join("larp.exe")],
            &Progress::default(),
        )
        .expect_err("running");
        assert!(matches!(err, ReleaseError::PortRunning(_)));
    }

    #[test]
    fn install_single_exe_replaces_exe_preserves_runtimes_and_rolls_back_on_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("darner");
        std::fs::create_dir_all(home.join("D3D12")).expect("d3d12");
        std::fs::write(home.join("D3D12").join("D3D12Core.dll"), "core").expect("dll");
        std::fs::create_dir_all(home.join("data")).expect("data");
        std::fs::write(home.join("data").join("keep.txt"), "keep").expect("keep");

        let exe1 = dir.path().join("darner-1.exe");
        std::fs::write(&exe1, b"MZ darner 1").expect("exe1");
        let rel1 = release_for("darner.exe", &exe1, "v2026.12.12.01");
        install_file(&EXE_CFG, &exe1, &rel1, &home, &[], &Progress::default()).expect("v1");
        assert_eq!(
            std::fs::read(home.join("darner.exe")).expect("read exe1"),
            b"MZ darner 1"
        );
        assert_eq!(
            std::fs::read(home.join("D3D12").join("D3D12Core.dll")).expect("dll kept"),
            b"core"
        );

        // Digest mismatch refuses before touching darner.exe.
        let mut bad_rel = rel1.clone();
        bad_rel.sha256 = HASH_A.to_string();
        let err = install_file(&EXE_CFG, &exe1, &bad_rel, &home, &[], &Progress::default())
            .expect_err("mismatch");
        assert!(matches!(err, ReleaseError::DigestMismatch { .. }));

        // Failed swap puts previous darner.exe and marker back.
        let exe2 = dir.path().join("darner-2.exe");
        std::fs::write(&exe2, b"MZ darner 2").expect("exe2");
        let rel2 = release_for("darner.exe", &exe2, "v2026.12.12.02");
        let before = tree(&home);
        let calls = RefCell::new(0usize);
        let err = install_file_with(
            &EXE_CFG,
            &exe2,
            &rel2,
            &home,
            &[],
            &Progress::default(),
            &|from, to| {
                let mut n = calls.borrow_mut();
                *n += 1;
                if *n == 3 {
                    return Err(std::io::Error::other("simulated marker rename failure"));
                }
                std::fs::rename(from, to)
            },
        )
        .expect_err("simulated fail");
        assert!(matches!(err, ReleaseError::Io(_)));
        assert_eq!(tree(&home), before);
        assert_eq!(
            read_installed(&EXE_CFG, &home).expect("marker intact").tag,
            "v2026.12.12.01"
        );
    }

    #[test]
    fn run_setup_command_writes_prefixed_log_and_returns_exit_code() {
        let dir = tempfile::tempdir().expect("tempdir");
        let logs = dir.path().join("logs");
        let rx = run_setup_command(
            Path::new("cmd.exe"),
            &["/C", "echo hello-setup"],
            dir.path(),
            logs.clone(),
            "darner-dlss",
        );
        let outcome = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("outcome");
        assert!(outcome.ok(), "{outcome:?}");
        let log_path = outcome.log.expect("log path");
        assert!(
            log_path
                .file_name()
                .expect("name")
                .to_string_lossy()
                .starts_with("darner-dlss-")
        );
        let text = std::fs::read_to_string(&log_path).expect("read log");
        assert!(text.contains("hello-setup"), "{text}");
    }

    #[test]
    fn decide_handles_tag_format_transitions_equal_tags_and_legacy_markers() {
        let base_latest = PortRelease {
            tag: "amd-4.7.1".into(),
            published: "2026-12-12T20:42:44Z".into(),
            asset_name: "larp-amd-4.7.1.zip".into(),
            download_url: "https://example.invalid/larp-amd-4.7.1.zip".into(),
            download_size: 100,
            sha256: HASH_A.into(),
            source_label: "GitHub",
            source_is_github: true,
        };
        assert_eq!(decide(None, &base_latest), PortAction::Install);

        let same_tag = PortInstalled {
            tag: "amd-4.7.1".into(),
            sha256: HASH_A.into(),
            installed_at: 10,
            published: String::new(),
        };
        assert_eq!(decide(Some(&same_tag), &base_latest), PortAction::UpToDate);

        // Tag-format transition from date-prefixed v2026.12.06-amd-4.5.1 -> amd-4.7.1
        let old_date_prefixed = PortInstalled {
            tag: "v2026.12.06-amd-4.5.1".into(),
            sha256: HASH_B.into(),
            installed_at: 10,
            published: "2026-12-06T22:13:37Z".into(),
        };
        assert_eq!(
            decide(Some(&old_date_prefixed), &base_latest),
            PortAction::Update
        );

        // Legacy marker with empty `published` still compares semver/tags cleanly.
        let legacy_older = PortInstalled {
            tag: "amd-4.6.1".into(),
            sha256: HASH_B.into(),
            installed_at: 10,
            published: String::new(),
        };
        assert_eq!(
            decide(Some(&legacy_older), &base_latest),
            PortAction::Update
        );
    }

    #[test]
    fn allow_unverified_accepts_missing_digest_prefers_verified_and_refuses_conflicts_or_errors() {
        const UNVERIFIED_CFG: PortReleaseConfig = PortReleaseConfig {
            allow_unverified: true,
            ..ZIP_CFG
        };
        let no_digest_json = r#"[{"tag_name":"amd-4.7.4","prerelease":false,"draft":false,"published_at":"2026-12-15T00:00:00Z","assets":[{"name":"larp-amd-4.7.4.zip","size":10,"browser_download_url":"https://git.gtahub.st/larp-amd-4.7.4.zip"}]}]"#;
        let verified_json = format!(
            r#"[{{"tag_name":"amd-4.7.4","prerelease":false,"draft":false,"published_at":"2026-12-15T00:00:00Z","assets":[{{"name":"larp-amd-4.7.4.zip","size":10,"browser_download_url":"https://gh/larp-amd-4.7.4.zip","digest":"sha256:{HASH_A}"}}]}}]"#
        );
        let sidecar_json = r#"[{"tag_name":"amd-4.7.4","prerelease":false,"draft":false,"published_at":"2026-12-15T00:00:00Z","assets":[{"name":"larp-amd-4.7.4.zip","size":10,"browser_download_url":"https://git.gtahub.st/larp-amd-4.7.4.zip"},{"name":"larp-amd-4.7.4.zip.sha256","size":78,"browser_download_url":"https://git.gtahub.st/larp-amd-4.7.4.zip.sha256"}]}]"#;

        // 1. Missing digest accepted when no source is verified.
        let unverified = latest_with(
            &UNVERIFIED_CFG,
            &|s| {
                if s == GH_SOURCE {
                    Ok(no_digest_json.into())
                } else {
                    Err(ReleaseError::Http(404))
                }
            },
            &|_, _| Err(ReleaseError::Io("no sidecar".into())),
        )
        .expect("unverified accepted");
        assert_eq!(unverified.sha256, "");
        assert!(!unverified.is_verified());

        // 2. Later verified source still wins over earlier unverified source.
        let preferred = latest_with(
            &UNVERIFIED_CFG,
            &|s| {
                if s == GH_SOURCE {
                    Ok(no_digest_json.into())
                } else {
                    Ok(verified_json.clone())
                }
            },
            &|_, _| Err(ReleaseError::Io("no sidecar".into())),
        )
        .expect("verified preferred");
        assert_eq!(preferred.source_label, GTAHUB_SOURCE.label);
        assert_eq!(preferred.sha256, HASH_A);
        assert!(preferred.is_verified());

        // 3. Checksum::Conflict is never downgraded to unverified.
        let conflict = latest_with(
            &UNVERIFIED_CFG,
            &|s| {
                if s == GH_SOURCE {
                    Ok(sidecar_json.into())
                } else {
                    Err(ReleaseError::Http(404))
                }
            },
            &|_, _| {
                Ok(format!(
                    "{HASH_A}  larp-amd-4.7.4.zip\n{HASH_B}  larp-amd-4.7.4.zip\n"
                ))
            },
        );
        assert_eq!(conflict, Err(ReleaseError::NoDigest("larp-amd-4.7.4.zip".into())));

        // 4. Sidecar fetch error is never downgraded to unverified.
        let sidecar_err = latest_with(
            &UNVERIFIED_CFG,
            &|s| {
                if s == GH_SOURCE {
                    Ok(sidecar_json.into())
                } else {
                    Err(ReleaseError::Http(404))
                }
            },
            &|_, _| Err(ReleaseError::Http(500)),
        );
        assert_eq!(sidecar_err, Err(ReleaseError::Http(500)));
    }

    #[test]
    fn install_file_with_handles_unverified_policy_strictly() {
        const UNVERIFIED_EXE_CFG: PortReleaseConfig = PortReleaseConfig {
            allow_unverified: true,
            ..EXE_CFG
        };
        let dir = tempfile::tempdir().expect("temp");
        let exe = dir.path().join("darner.exe");
        std::fs::write(&exe, b"MZ-test").expect("exe");
        let expected_hash = sha256_file(&exe).expect("hash");

        let mut release = release_for("darner.exe", &exe, "v1.0.0");
        release.sha256.clear();

        // Rejected when allow_unverified is false.
        let strict_home = dir.path().join("strict");
        assert_eq!(
            install_file_with(
                &EXE_CFG,
                &exe,
                &release,
                &strict_home,
                &[],
                &Progress::default(),
                &|from, to| std::fs::rename(from, to),
            ),
            Err(ReleaseError::NoDigest("darner.exe".into()))
        );

        // Allowed when allow_unverified is true and sha256 is empty; marker stores computed hash.
        let unverified_home = dir.path().join("unverified");
        install_file_with(
            &UNVERIFIED_EXE_CFG,
            &exe,
            &release,
            &unverified_home,
            &[],
            &Progress::default(),
            &|from, to| std::fs::rename(from, to),
        )
        .expect("unverified install");
        let marker = read_installed(&UNVERIFIED_EXE_CFG, &unverified_home).expect("marker");
        assert_eq!(marker.sha256, expected_hash);
        assert_eq!(marker.sha256.len(), 64);

        // DigestMismatch is still rejected even when allow_unverified is true.
        let mut wrong = release.clone();
        wrong.sha256 = HASH_A.into();
        let mismatch = install_file_with(
            &UNVERIFIED_EXE_CFG,
            &exe,
            &wrong,
            &dir.path().join("mismatch"),
            &[],
            &Progress::default(),
            &|from, to| std::fs::rename(from, to),
        );
        assert!(matches!(mismatch, Err(ReleaseError::DigestMismatch { .. })));

        // Malformed non-empty sha256 is rejected even when allow_unverified is true.
        let mut malformed = release;
        malformed.sha256 = "not-a-sha256".into();
        assert_eq!(
            install_file_with(
                &UNVERIFIED_EXE_CFG,
                &exe,
                &malformed,
                &dir.path().join("malformed"),
                &[],
                &Progress::default(),
                &|from, to| std::fs::rename(from, to),
            ),
            Err(ReleaseError::NoDigest("darner.exe".into()))
        );
    }

    #[test]
    fn download_unverified_url_refuses_http() {
        let dir = tempfile::tempdir().expect("temp");
        let dest = dir.path().join("file.zip");
        let err = download_unverified_url(
            "http://example.invalid/file.zip",
            10,
            &dest,
            &Progress::default(),
            &|e| GTAHUB_SOURCE.told(e),
        );
        assert_eq!(
            err,
            Err(ReleaseError::Mirror(
                "could not reach git.gtahub.st: refusing non-HTTPS unverified download".into()
            ))
        );
        assert!(!err.expect_err("refused").to_string().contains("GitHub"));
        assert!(!dest.exists());
    }
}
