//! VODKA, the NVIDIA-only Windows fork of larp (https://github.com/skuza-oss/vodka):
//! which release is the newest, whether the installed copy is current, and
//! downloading, verifying and installing it into VODKA's home, preparing its
//! runtimes, and what the launcher needs to know before a launch. No UI here;
//! the VODKA tab calls these functions.
//!
//! The releases are read from GitHub first, then from VODKA's own server
//! (git.vodka.build) and a Gitea mirror (git.gtahub.st) when the ones before
//! fail or list nothing usable. A zip the user downloaded by hand can be
//! installed too ([`install_local`]). A release has
//! two assets, `vodka-win64.zip` and `SHA256SUMS.txt`; the zip is checked
//! against the SHA-256 GitHub lists for it (its `digest`), else against its
//! line in the release's `SHA256SUMS.txt`, and a zip without either is
//! refused. The zip is flat (`vodka.exe`, `vodka-launcher.exe`, `scripts\`,
//! `shader-replace\`, ...) and has no Direct3D 12 runtime: `scripts\get-runtimes.ps1`
//! fetches the runtimes into folders beside `vodka.exe` ([`runtimes_command`]).

use std::cmp::Ordering;
use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};

use serde::{Deserialize, Serialize};

use crate::larp_release::{
    Checksum, Progress, RawAsset, RawRelease, ReleaseError, Stage, compare_versions, download_url,
    find_checksum, get_text_told, io_error, is_pre_release_tag, is_sums_file, parse_digest,
    sha256_file, told_about, unpack_without,
};
use crate::settings::GpuVendor;
use crate::settings::larp_ini::vodka_running_in;

/// GitHub's list of VODKA's releases, newest first.
pub const GITHUB_RELEASES_URL: &str =
    "https://api.github.com/repos/skuza-oss/vodka/releases?per_page=30";

/// VODKA's own server's list of the same releases (Gitea's API), newest first.
pub const HOME_RELEASES_URL: &str =
    "https://git.vodka.build/api/v1/repos/skuza/vodka/releases?limit=30";

/// That server's name, as told to the user.
pub const HOME_LABEL: &str = "git.vodka.build";

/// The mirror's list of the same releases (Gitea's API), newest first.
pub const MIRROR_RELEASES_URL: &str =
    "https://git.gtahub.st/api/v1/repos/skuza/vodka/releases?limit=30";

/// The mirror's name, as told to the user.
pub const MIRROR_LABEL: &str = "git.gtahub.st";

/// The release's package.
pub const ZIP_NAME: &str = "vodka-win64.zip";

/// The file the launcher writes in VODKA's home after an install.
pub const MARKER_NAME: &str = ".emu-launcher-vodka.toml";

/// VODKA's executable, in the root of its home.
pub const EXE_NAME: &str = "vodka.exe";

/// The folder of the home a download is kept in while it is installed.
const DOWNLOAD_DIR: &str = ".download";

/// The folder of the home the zip is unpacked into before anything is replaced.
const STAGING_DIR: &str = ".staging";

/// The folder of the home the replaced entries wait in until the install is
/// through (they go back when it fails).
const OLD_DIR: &str = ".old";

/// Top-level names a package never writes: the user's own folders.
const NEVER_TOUCHED: [&str; 4] = ["cache", "data", "mods", "logs"];

/// `CREATE_NO_WINDOW`: the runtimes script runs with no console window.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

// ---------------------------------------------------------------------------
// Releases.

/// Where a release (its listing, its checksum file, its package) comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VodkaSource {
    GitHub,
    /// VODKA's own Gitea server ([`HOME_LABEL`]): no digests either.
    Home,
    /// The Gitea mirror ([`MIRROR_LABEL`]): its assets carry no digest.
    Mirror,
}

impl VodkaSource {
    /// The name shown to the user.
    pub fn label(self) -> &'static str {
        match self {
            VodkaSource::GitHub => "GitHub",
            VodkaSource::Home => HOME_LABEL,
            VodkaSource::Mirror => MIRROR_LABEL,
        }
    }

    /// `error` as told for this source: GitHub's words already name GitHub,
    /// the other servers' network errors name that server.
    fn told(self, error: ReleaseError) -> ReleaseError {
        match self {
            VodkaSource::GitHub => error,
            VodkaSource::Home | VodkaSource::Mirror => {
                told_about(self.label(), error, ReleaseError::Mirror)
            }
        }
    }
}

/// The newest stable VODKA release, its package's SHA-256 settled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VodkaRelease {
    pub tag: String,
    /// `published_at` as the source gives it (`2026-12-05T10:11:12Z`); empty
    /// when it does not say.
    pub published: String,
    /// Where `vodka-win64.zip` is downloaded from: the `source`'s own address.
    pub zip_url: String,
    pub zip_size: u64,
    /// The lower-case SHA-256 of the zip: GitHub's digest, else the line of
    /// the release's `SHA256SUMS.txt`.
    pub sha256: String,
    /// Which listing this release was taken from.
    pub source: VodkaSource,
}

/// A release picked from a listing whose checksum is not settled yet:
/// [`VodkaPicked::complete`] does that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VodkaPicked {
    /// The release; its `sha256` stays empty until the checksum is settled.
    release: VodkaRelease,
    /// The zip's digest, when its listing has one (GitHub's).
    digest: Option<String>,
    /// The release's `SHA256SUMS.txt`, when it has one.
    sums_url: Option<String>,
}

impl VodkaPicked {
    pub fn tag(&self) -> &str {
        &self.release.tag
    }

    pub fn source(&self) -> VodkaSource {
        self.release.source
    }

    /// The release with its SHA-256 settled: the zip's digest; else the zip's
    /// line in the release's checksum file, read by `fetch_sums` (given the
    /// source and the file's address). No digest and no such line (or lines
    /// that disagree, or no checksum file) refuses the release with
    /// [`ReleaseError::NoDigest`]; a checksum file that could not be read is
    /// that read's error.
    pub fn complete(
        self,
        fetch_sums: &dyn Fn(VodkaSource, &str) -> Result<String, ReleaseError>,
    ) -> Result<VodkaRelease, ReleaseError> {
        let mut release = self.release;
        if let Some(digest) = self.digest {
            release.sha256 = digest;
            return Ok(release);
        }
        let refused = || ReleaseError::NoDigest(ZIP_NAME.to_string());
        let Some(url) = &self.sums_url else {
            return Err(refused());
        };
        let text = fetch_sums(release.source, url)?;
        match find_checksum(&text, ZIP_NAME) {
            Checksum::Found(hash) => {
                release.sha256 = hash;
                Ok(release)
            }
            Checksum::Conflict | Checksum::Nothing => Err(refused()),
        }
    }
}

/// The newest stable release of one source's listing that has a
/// `vodka-win64.zip`: not a draft, not a pre-release (the listing's flag or a
/// pre-release tag such as `-rc.1`), the highest version
/// ([`compare_versions`]), of equal ones the first listed.
fn pick_from(source: VodkaSource, json: &str) -> Result<VodkaPicked, ReleaseError> {
    let releases: Vec<RawRelease> = serde_json::from_str(json)
        .map_err(|error| source.told(ReleaseError::Parse(error.to_string())))?;
    let mut best: Option<(&RawRelease, &RawAsset)> = None;
    for release in &releases {
        if release.draft
            || release.prerelease
            || release.tag_name.trim().is_empty()
            || is_pre_release_tag(&release.tag_name)
        {
            continue;
        }
        let Some(zip) = release
            .assets
            .iter()
            .find(|asset| asset.name.eq_ignore_ascii_case(ZIP_NAME))
            .filter(|asset| !asset.browser_download_url.is_empty())
        else {
            continue;
        };
        if best.is_none_or(|(held, _)| {
            compare_versions(&release.tag_name, &held.tag_name) == Ordering::Greater
        }) {
            best = Some((release, zip));
        }
    }
    let (release, zip) = best.ok_or(ReleaseError::NoVodkaRelease)?;
    let sums_url = release
        .assets
        .iter()
        .find(|asset| is_sums_file(&asset.name) && !asset.browser_download_url.is_empty())
        .map(|asset| asset.browser_download_url.clone());
    Ok(VodkaPicked {
        release: VodkaRelease {
            tag: release.tag_name.clone(),
            published: release.published_at.clone().unwrap_or_default(),
            zip_url: zip.browser_download_url.clone(),
            zip_size: zip.size,
            sha256: String::new(),
            source,
        },
        digest: zip.digest.as_deref().and_then(parse_digest),
        sums_url,
    })
}

/// Picks the newest stable release from the two sources' releases JSON (each
/// `None` when its fetch failed): GitHub's when its list has one, else the
/// mirror's (GitHub failed, listed nothing, or listed no usable release). The
/// checksum is settled by [`VodkaPicked::complete`]. Nothing usable anywhere
/// is the first error met: GitHub's, else the mirror's.
pub fn pick_latest(
    github_json: Option<&str>,
    mirror_json: Option<&str>,
) -> Result<VodkaPicked, ReleaseError> {
    let mut first_error = None;
    for (source, json) in [
        (VodkaSource::GitHub, github_json),
        (VodkaSource::Mirror, mirror_json),
    ] {
        let Some(json) = json else { continue };
        match pick_from(source, json) {
            Ok(picked) => return Ok(picked),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    Err(first_error
        .unwrap_or_else(|| ReleaseError::Network("no release list could be read".to_string())))
}

// ---------------------------------------------------------------------------
// HTTP.

/// Downloads GitHub's releases JSON.
pub fn fetch_github_json() -> Result<String, ReleaseError> {
    get_text_told(
        GITHUB_RELEASES_URL,
        "application/vnd.github+json",
        &|error| VodkaSource::GitHub.told(error),
    )
}

/// Downloads the releases JSON of VODKA's own server.
pub fn fetch_home_json() -> Result<String, ReleaseError> {
    get_text_told(HOME_RELEASES_URL, "application/json", &|error| {
        VodkaSource::Home.told(error)
    })
}

/// Downloads the mirror's releases JSON.
pub fn fetch_mirror_json() -> Result<String, ReleaseError> {
    get_text_told(MIRROR_RELEASES_URL, "application/json", &|error| {
        VodkaSource::Mirror.told(error)
    })
}

/// A release's checksum file, read from its own source.
fn fetch_sums_file(source: VodkaSource, url: &str) -> Result<String, ReleaseError> {
    get_text_told(url, "*/*", &|error| source.told(error))
}

/// The newest stable release as the listings the fetchers read give it:
/// GitHub's first, then VODKA's own server's, then the mirror's, each only
/// when the ones before failed, or list no usable release, or that release's
/// checksum cannot be settled. All failing is GitHub's error.
pub fn latest_with(
    github: &dyn Fn() -> Result<String, ReleaseError>,
    home: &dyn Fn() -> Result<String, ReleaseError>,
    mirror: &dyn Fn() -> Result<String, ReleaseError>,
    fetch_sums: &dyn Fn(VodkaSource, &str) -> Result<String, ReleaseError>,
) -> Result<VodkaRelease, ReleaseError> {
    let from = |source: VodkaSource, fetch: &dyn Fn() -> Result<String, ReleaseError>| {
        fetch()
            .and_then(|json| pick_from(source, &json))
            .and_then(|picked| picked.complete(fetch_sums))
    };
    from(VodkaSource::GitHub, github).or_else(|github_error| {
        from(VodkaSource::Home, home)
            .or_else(|_| from(VodkaSource::Mirror, mirror))
            .map_err(|_| github_error)
    })
}

/// The newest stable VODKA release GitHub (else VODKA's own server, else the
/// mirror) lists now.
pub fn check_latest() -> Result<VodkaRelease, ReleaseError> {
    latest_with(
        &fetch_github_json,
        &fetch_home_json,
        &fetch_mirror_json,
        &fetch_sums_file,
    )
}

// ---------------------------------------------------------------------------
// What is installed.

/// What the launcher knows of an installed VODKA (its marker in the home).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VodkaInstalled {
    pub tag: String,
    #[serde(default)]
    pub sha256: String,
    /// Unix seconds.
    #[serde(default)]
    pub installed_at: u64,
}

/// The installed VODKA of a home: the launcher's marker. `None` when there is
/// none or it is unreadable.
pub fn read_installed(home: &Path) -> Option<VodkaInstalled> {
    let text = std::fs::read_to_string(home.join(MARKER_NAME)).ok()?;
    toml::from_str(&text).ok()
}

fn marker_text(installed: &VodkaInstalled) -> Result<String, ReleaseError> {
    toml::to_string(installed).map_err(|error| ReleaseError::Io(error.to_string()))
}

/// Writes the marker into a home.
pub fn write_marker(home: &Path, installed: &VodkaInstalled) -> Result<(), ReleaseError> {
    std::fs::write(home.join(MARKER_NAME), marker_text(installed)?)
        .map_err(|error| io_error("writing the install marker", error))
}

/// What the saves switch calls the runner: `vodka <tag>` when the marker says
/// which release is installed, else `vodka`
/// ([`crate::saves::runner_identity`] names larp's runners the same way).
pub fn identity(home: &Path) -> String {
    match read_installed(home) {
        Some(installed) => format!("vodka {}", installed.tag),
        None => "vodka".to_string(),
    }
}

/// What to do about the installed VODKA.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VodkaAction {
    Install,
    Update,
    UpToDate,
}

/// Decides: nothing installed is an install; an older tag than the latest is
/// an update; the same tag or a newer one is up to date.
pub fn decide(installed: Option<&VodkaInstalled>, latest: &VodkaRelease) -> VodkaAction {
    match installed {
        None => VodkaAction::Install,
        Some(installed) => {
            if compare_versions(&latest.tag, &installed.tag) == Ordering::Greater {
                VodkaAction::Update
            } else {
                VodkaAction::UpToDate
            }
        }
    }
}

// ---------------------------------------------------------------------------
// What a failure says.

/// What a failed check or download says when no server could be reached or
/// answered with something usable: calm, the same for every cause, and with
/// the way that still works.
pub const UNREACHABLE: &str = "None of VODKA's servers (GitHub, git.vodka.build, git.gtahub.st) gave the launcher a release. You can download it in your browser and use Install from zip.";

/// The line for a failed check, install or download, in the user's words:
/// [`UNREACHABLE`] for the network's errors, and what happened and what was
/// left alone for the rest.
pub fn calm_error(error: &ReleaseError) -> String {
    match error {
        ReleaseError::Network(_)
        | ReleaseError::RateLimited(_)
        | ReleaseError::Http(_)
        | ReleaseError::Parse(_)
        | ReleaseError::Remote { .. }
        | ReleaseError::Mirror(_) => UNREACHABLE.to_string(),
        ReleaseError::NoVodkaRelease => {
            "No VODKA release is available right now; try again later.".to_string()
        }
        ReleaseError::VodkaRunning => {
            "VODKA is running: close the game and VODKA's settings app, then try again.".to_string()
        }
        ReleaseError::NoDigest(_) => {
            "The release lists no SHA-256 to check the download against, so nothing was installed."
                .to_string()
        }
        ReleaseError::DigestMismatch { .. } => {
            "The download did not match its SHA-256, so nothing was installed; try again."
                .to_string()
        }
        ReleaseError::BadZip(_) | ReleaseError::NoVodkaExe => {
            "The download is not a usable VODKA package, so nothing was changed.".to_string()
        }
        ReleaseError::Cancelled => "Cancelled; nothing was changed.".to_string(),
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Graphics cards.

/// The first VODKA release with experimental AMD Radeon support.
pub const AMD_MIN_VERSION: &str = "v0.7.0";

/// Whether VODKA `tag` supports AMD Radeon GPUs (experimental support
/// landed in `v0.7.0`).
pub fn supports_amd_version(tag: &str) -> bool {
    compare_versions(tag, AMD_MIN_VERSION) != Ordering::Less
}

/// Whether VODKA runs on the card of `vendor` and hardware features (`sm66`,
/// `mesh_shaders`).
pub fn supported_adapter(
    vendor: Option<GpuVendor>,
    sm66: bool,
    mesh_shaders: bool,
) -> Result<(), String> {
    match vendor {
        Some(GpuVendor::Nvidia | GpuVendor::Amd) => {
            if !sm66 || !mesh_shaders {
                Err(
                    "VODKA requires Shader Model 6.6 and mesh shaders (NVIDIA GeForce RTX or AMD Radeon RX 6000+); this GPU does not support them."
                        .to_string(),
                )
            } else {
                Ok(())
            }
        }
        Some(GpuVendor::Intel) => Err(
            "VODKA runs on NVIDIA GeForce RTX and AMD Radeon (v0.7.0+, experimental) cards only: \
             Intel Arc cards are not supported. Use larp's Intel Arc build."
                .to_string(),
        ),
        Some(GpuVendor::Other) => Err(
            "VODKA runs on NVIDIA GeForce RTX and AMD Radeon (v0.7.0+, experimental) cards only."
                .to_string(),
        ),
        None => Err("No graphics card detected yet.".to_string()),
    }
}

/// Whether VODKA runs on the card of `vendor` (`None`: no card is known yet):
/// NVIDIA GeForce RTX (primary) and AMD Radeon (`v0.7.0+`, experimental).
/// Otherwise the reason, short and in the user's words.
pub fn supported(vendor: Option<GpuVendor>) -> Result<(), String> {
    supported_adapter(vendor, true, true)
}

// ---------------------------------------------------------------------------
// Install.

/// What an install did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VodkaReport {
    /// Files unpacked from the zip.
    pub files: usize,
    /// The top-level entries of the home the zip replaced or added.
    pub entries: Vec<String>,
}

/// Whether a top-level name of a package is one the install never writes: the
/// user's own folders and the install's own working places.
fn is_reserved(name: &str) -> bool {
    let name = name.to_lowercase();
    [DOWNLOAD_DIR, STAGING_DIR, OLD_DIR, MARKER_NAME]
        .iter()
        .any(|reserved| name == *reserved || name == format!("{reserved}.new"))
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

/// One top-level entry the swap has handled.
struct Swapped {
    name: String,
    /// The home had an entry of this name, now in the old folder.
    had_old: bool,
    /// The new entry is in the home.
    placed: bool,
}

/// Puts the top-level entries of `staging` into `home`, each replacing the
/// home's entry of that name (which waits in `old` meanwhile), then makes the
/// marker (`marker_text`) the home's own. `rename` is `std::fs::rename` (a
/// test makes it fail). A failure puts everything back as it was and says so;
/// `old` is removed once nothing needs it any more (it stays when something
/// could not be put back).
fn replace_entries(
    staging: &Path,
    old: &Path,
    home: &Path,
    marker_text: &str,
    rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<Vec<String>, ReleaseError> {
    let mut names: Vec<String> = std::fs::read_dir(staging)
        .map_err(|error| io_error("reading the package", error))?
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !is_never_touched(name))
        .collect();
    names.sort();
    std::fs::create_dir_all(old).map_err(|error| io_error("making the old folder", error))?;
    let marker = home.join(MARKER_NAME);
    let marker_new = home.join(format!("{MARKER_NAME}.new"));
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
            rename(&staging.join(name), &target)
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

/// [`install_zip`] with the `rename` of [`replace_entries`] given.
fn install_zip_with(
    zip_path: &Path,
    release: &VodkaRelease,
    home: &Path,
    running_images: &[PathBuf],
    progress: &Progress,
    rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<VodkaReport, ReleaseError> {
    if vodka_running_in(home, running_images) {
        return Err(ReleaseError::VodkaRunning);
    }
    // Nothing is installed from a zip whose SHA-256 is not the release's.
    if release.sha256.len() != 64 {
        return Err(ReleaseError::NoDigest(ZIP_NAME.to_string()));
    }
    progress.set_stage(Stage::Verifying);
    let got = sha256_file(zip_path)?;
    if !got.eq_ignore_ascii_case(&release.sha256) {
        return Err(ReleaseError::DigestMismatch {
            expected: release.sha256.to_lowercase(),
            got,
        });
    }
    std::fs::create_dir_all(home).map_err(|error| io_error("making the install folder", error))?;
    let staging = home.join(STAGING_DIR);
    let old = home.join(OLD_DIR);
    let _ = std::fs::remove_dir_all(&staging);
    let _ = std::fs::remove_dir_all(&old);
    std::fs::create_dir_all(&staging)
        .map_err(|error| io_error("making the staging folder", error))?;
    let installed = VodkaInstalled {
        tag: release.tag.clone(),
        sha256: got,
        installed_at: crate::larp_update::unix_now(),
    };
    let result = (|| {
        let files = unpack_without(zip_path, &staging, progress, None)?;
        if !staging.join(EXE_NAME).is_file() {
            return Err(ReleaseError::NoVodkaExe);
        }
        let reserved = std::fs::read_dir(&staging)
            .map_err(|error| io_error("reading the package", error))?
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .find(|name| is_reserved(name));
        if let Some(name) = reserved {
            return Err(ReleaseError::BadZip(format!("unsafe path {name:?}")));
        }
        if progress.is_cancelled() {
            return Err(ReleaseError::Cancelled);
        }
        let entries = replace_entries(&staging, &old, home, &marker_text(&installed)?, rename)?;
        Ok(VodkaReport { files, entries })
    })();
    let _ = std::fs::remove_dir_all(&staging);
    result
}

/// Installs the package `zip_path` (release `release`'s) into `home`:
///
/// - refuses while a `vodka.exe` or `vodka-launcher.exe` of this home runs
///   (`running_images`: the running images, [`crate::settings::larp_ini::running_vodka_images`]);
/// - refuses a zip whose SHA-256 is not `release.sha256`, before anything is
///   written;
/// - unpacks into `<home>\.staging` (entries with an absolute or `..` path
///   fail the install) and needs a `vodka.exe` in it;
/// - replaces only the top-level entries the zip contains, each wholesale (a
///   file or folder the new version dropped goes with its folder), and keeps
///   everything else of the home: the runtimes (`D3D12`, `dlss`, `dlss-int8`,
///   `streamline`, `mfg`, `fsr`, `xess`, SDL3), `cache`, `data`, `mods`, `logs`
///   and any file of the user. A `cache`, `data`, `mods` or `logs` the zip
///   carried would not be written either;
/// - writes the marker.
///
/// The staging folder is removed on success and on failure, and a failure
/// leaves the previous install as it was.
pub fn install_zip(
    zip_path: &Path,
    release: &VodkaRelease,
    home: &Path,
    running_images: &[PathBuf],
    progress: &Progress,
) -> Result<VodkaReport, ReleaseError> {
    install_zip_with(
        zip_path,
        release,
        home,
        running_images,
        progress,
        &|from, to| std::fs::rename(from, to),
    )
}

/// Downloads `release`'s zip into `<home>\.download` (checked against its
/// SHA-256 while it arrives) and installs it ([`install_zip`]). The download
/// folder is removed on success and on failure.
pub fn install(
    release: &VodkaRelease,
    home: &Path,
    running_images: &[PathBuf],
    progress: &Progress,
) -> Result<VodkaReport, ReleaseError> {
    if vodka_running_in(home, running_images) {
        return Err(ReleaseError::VodkaRunning);
    }
    let home_existed = home.is_dir();
    let downloads = home.join(DOWNLOAD_DIR);
    let zip = downloads.join(ZIP_NAME);
    let _ = std::fs::remove_dir_all(&downloads);
    let result = download_url(
        &release.zip_url,
        release.zip_size,
        &release.sha256,
        &zip,
        progress,
        &|error| release.source.told(error),
    )
    .and_then(|()| install_zip(&zip, release, home, running_images, progress));
    let _ = std::fs::remove_dir_all(&downloads);
    if result.is_err() && !home_existed {
        // A folder this attempt made and left empty.
        let _ = std::fs::remove_dir(home);
    }
    result
}

// ---------------------------------------------------------------------------
// A zip downloaded by hand.

/// The version a package's `CHANGELOG.md` starts with, as a tag: the first
/// `## ` heading that begins with a version (`## 0.9.2 - ...` is `v0.9.2`).
fn changelog_tag(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let word = line.strip_prefix("## ")?.split_whitespace().next()?;
        let version = word.trim_start_matches(['v', 'V']);
        let parts: Vec<&str> = version.split('.').collect();
        (parts.len() >= 2
            && parts
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())))
        .then(|| format!("v{version}"))
    })
}

/// Which version the package `zip_path` is, by its own changelog.
fn zip_tag(zip_path: &Path) -> Result<String, ReleaseError> {
    let bad = |why: String| ReleaseError::BadZip(why);
    let file = File::open(zip_path).map_err(|error| io_error("opening the package", error))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|error| bad(error.to_string()))?;
    let entry = archive
        .by_name("CHANGELOG.md")
        .map_err(|error| bad(error.to_string()))?;
    let mut bytes = Vec::new();
    // The newest version is at the top: the start of the file is enough.
    entry
        .take(64 * 1024)
        .read_to_end(&mut bytes)
        .map_err(|error| bad(error.to_string()))?;
    changelog_tag(&String::from_utf8_lossy(&bytes))
        .ok_or_else(|| bad("its changelog names no version".to_string()))
}

/// Whether a `SHA256SUMS*.txt` in the folder of `zip_path` lists `sha256` for
/// the package. Any of them will do: a browser names a second download
/// `SHA256SUMS (1).txt`, and an older release's may still be there.
fn listed_beside(zip_path: &Path, sha256: &str) -> bool {
    let Some(entries) = zip_path.parent().and_then(|dir| std::fs::read_dir(dir).ok()) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        name.starts_with("sha256sums")
            && name.ends_with(".txt")
            && entry.metadata().is_ok_and(|meta| meta.len() <= 1024 * 1024)
            && std::fs::read_to_string(entry.path()).is_ok_and(|text| {
                matches!(find_checksum(&text, ZIP_NAME),
                    Checksum::Found(hash) if hash.eq_ignore_ascii_case(sha256))
            })
    })
}

/// Installs a `vodka-win64.zip` the user downloaded by hand, as
/// [`install_zip`] does. Its SHA-256 must be in a `SHA256SUMS.txt` beside it
/// ([`ReleaseError::NoDigest`] otherwise); its version is its changelog's.
/// Returns the tag installed. The user's files are only read.
pub fn install_local(
    zip_path: &Path,
    home: &Path,
    running_images: &[PathBuf],
    progress: &Progress,
) -> Result<String, ReleaseError> {
    if vodka_running_in(home, running_images) {
        return Err(ReleaseError::VodkaRunning);
    }
    progress.set_stage(Stage::Verifying);
    let sha256 = sha256_file(zip_path)?;
    if !listed_beside(zip_path, &sha256) {
        return Err(ReleaseError::NoDigest(ZIP_NAME.to_string()));
    }
    let release = VodkaRelease {
        tag: zip_tag(zip_path)?,
        published: String::new(),
        zip_url: String::new(),
        zip_size: 0,
        sha256,
        source: VodkaSource::Home,
    };
    install_zip(zip_path, &release, home, running_images, progress)?;
    Ok(release.tag)
}

/// What an install from a zip says when the checksum file is not there or
/// does not list this zip.
pub const LOCAL_UNVERIFIED: &str = "Nothing was installed: no SHA256SUMS.txt next to that zip matches it. Download vodka-win64.zip and SHA256SUMS.txt of the same release from VODKA's site into one folder, then try again.";

/// [`calm_error`] for [`install_local`].
pub fn calm_local_error(error: &ReleaseError) -> String {
    match error {
        ReleaseError::NoDigest(_) => LOCAL_UNVERIFIED.to_string(),
        other => calm_error(other),
    }
}

// ---------------------------------------------------------------------------
// Runtimes.

/// Whether VODKA's Direct3D 12 runtime is there: `D3D12\D3D12Core.dll` beside
/// `vodka.exe`, which the package does not carry.
pub fn runtimes_ready(home: &Path) -> bool {
    home.join("D3D12").join("D3D12Core.dll").is_file()
}

/// The command that fetches VODKA's runtimes (its default set: D3D12, DLSS,
/// Streamline, MFG, FSR, XeSS, SDL3): the package's own
/// `scripts\get-runtimes.ps1` with `-Destination <home>`, from the home, with
/// no window. The script downloads each runtime from its publisher, checks its
/// SHA-256 and writes it into a folder beside `vodka.exe`. Add `-Components`
/// to the returned command to fetch some only.
pub fn runtimes_command(home: &Path) -> Command {
    let mut command = Command::new("powershell.exe");
    command
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(home.join("scripts").join("get-runtimes.ps1"))
        .arg("-Destination")
        .arg(home)
        .current_dir(home)
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    command
}

/// How a logged command ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimesOutcome {
    /// The log its output went to (`runtimes-<local time>.log`), when it could
    /// be made.
    pub log: Option<PathBuf>,
    /// The exit code; `None` when the command did not run or did not end
    /// with one.
    pub exit_code: Option<i32>,
    /// What went wrong around the command (no log, no start), as text.
    pub error: Option<String>,
}

impl RuntimesOutcome {
    /// The command ran and exited with 0.
    pub fn ok(&self) -> bool {
        self.exit_code == Some(0)
    }
}

/// The local time as `YYYYMMDD-HHMMSS`.
fn local_stamp() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: `GetLocalTime` only fills in and returns a `SYSTEMTIME`.
    let now = unsafe { GetLocalTime() };
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond
    )
}

/// A new `<prefix>-<local time>.log` in `dir` (made if it is not there);
/// `-2`, `-3`, ... when that name is taken.
pub(crate) fn create_prefixed_log(dir: &Path, prefix: &str) -> std::io::Result<(PathBuf, File)> {
    std::fs::create_dir_all(dir)?;
    let stamp = local_stamp();
    for n in 1..=1000u32 {
        let name = if n == 1 {
            format!("{prefix}-{stamp}.log")
        } else {
            format!("{prefix}-{stamp}-{n}.log")
        };
        let path = dir.join(name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::other("no free log name"))
}

/// Runs `command` to its end with its stdout and stderr in one new log under
/// `logs` (its first line is the command).
fn run_to_log(mut command: Command, logs: &Path, prefix: &str) -> RuntimesOutcome {
    let failed = |log: Option<PathBuf>, error: String| RuntimesOutcome {
        log,
        exit_code: None,
        error: Some(error),
    };
    let (path, mut file) = match create_prefixed_log(logs, prefix) {
        Ok(made) => made,
        Err(error) => return failed(None, format!("could not make the log: {error}")),
    };
    let both = file.try_clone();
    let _ = writeln!(file, "{command:?}");
    let Ok(err) = both else {
        return failed(Some(path), "could not share the log".to_string());
    };
    command.stdout(Stdio::from(file)).stderr(Stdio::from(err));
    match command.status() {
        Ok(status) => RuntimesOutcome {
            log: Some(path),
            exit_code: status.code(),
            error: None,
        },
        Err(error) => failed(Some(path), format!("could not start it: {error}")),
    }
}

/// Runs `command` on a background thread with its output in a new log under
/// `logs` named `<prefix>-<local time>.log`; the outcome arrives on the
/// channel when it ends.
pub(crate) fn run_logged_prefixed(
    command: Command,
    logs: PathBuf,
    prefix: &'static str,
) -> Receiver<RuntimesOutcome> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(run_to_log(command, &logs, prefix));
    });
    receiver
}

/// Runs `command` on a background thread with its output in a new log under
/// `logs`; the outcome arrives on the channel when it ends.
pub fn run_logged(command: Command, logs: PathBuf) -> Receiver<RuntimesOutcome> {
    run_logged_prefixed(command, logs, "runtimes")
}

/// Fetches VODKA's runtimes ([`runtimes_command`]) on a background thread,
/// its output in `<logs>\vodka\runtimes-<local time>.log`; the outcome (the
/// exit code) arrives on the channel when the script ends.
pub fn run_runtimes(home: &Path) -> Receiver<RuntimesOutcome> {
    run_logged(runtimes_command(home), crate::settings::logs_dir("vodka"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::time::Duration;
    use zip::write::SimpleFileOptions;

    // -- release listings ----------------------------------------------------

    const SUMS_LINE: &str =
        "a7d809ff99f24631cb1c5fc1fb583a1cd3e889ec0c46d1b867d0f00262e7e1f8  vodka-win64.zip";
    const SUMS_HASH: &str = "a7d809ff99f24631cb1c5fc1fb583a1cd3e889ec0c46d1b867d0f00262e7e1f8";

    /// A releases list as GitHub shapes it: the assets carry a `digest`.
    fn github_json() -> String {
        let release = |tag: &str, pre: bool, draft: bool, zip: bool, digest: char| {
            let zip_asset = if zip {
                format!(
                    r#"{{"name":"vodka-win64.zip","size":17000000,"browser_download_url":"https://github.example/{tag}/vodka-win64.zip","digest":"sha256:{}"}},"#,
                    digest.to_string().repeat(64)
                )
            } else {
                String::new()
            };
            format!(
                r#"{{"tag_name":"{tag}","name":"VODKA {tag}","prerelease":{pre},"draft":{draft},"published_at":"2026-12-0{}T10:11:12Z","assets":[{zip_asset}{{"name":"SHA256SUMS.txt","size":90,"browser_download_url":"https://github.example/{tag}/SHA256SUMS.txt","digest":"sha256:{}"}}]}}"#,
                if draft { 9 } else { 5 },
                "0".repeat(64)
            )
        };
        let list = [
            release("v0.6.0", false, true, true, 'd'),
            release("v0.5.9-beta.1", true, false, true, 'e'),
            release("v0.5.8-rc.1", false, false, true, 'f'),
            release("v0.5.7", false, false, false, 'b'),
            release("v0.5.5", false, false, true, 'a'),
            release("v0.5.4", false, false, true, 'c'),
        ];
        format!("[{}]", list.join(","))
    }

    /// A releases list as Gitea shapes it: no digests, a checksum file each.
    fn mirror_json(sums: bool) -> String {
        let sums_asset = if sums {
            r#",{"name":"SHA256SUMS.txt","size":90,"browser_download_url":"https://mirror.example/v0.5.5/SHA256SUMS.txt"}"#
        } else {
            ""
        };
        format!(
            r#"[{{"tag_name":"v0.5.5","name":"VODKA v0.5.5","prerelease":false,"draft":false,"published_at":"2026-12-05T10:11:12Z","assets":[{{"name":"vodka-win64.zip","size":17000000,"browser_download_url":"https://mirror.example/v0.5.5/vodka-win64.zip"}}{sums_asset}]}}]"#
        )
    }

    fn no_sums(_: VodkaSource, _: &str) -> Result<String, ReleaseError> {
        panic!("no checksum file should be read");
    }

    #[test]
    fn github_listing_picks_the_newest_stable_release_with_its_digest() {
        let picked = pick_latest(Some(&github_json()), None).expect("a release");
        // Not v0.6.0 (a draft), v0.5.9-beta.1 (flagged), v0.5.8-rc.1 (a
        // pre-release tag) nor v0.5.7 (no zip).
        assert_eq!(picked.tag(), "v0.5.5");
        assert_eq!(picked.source(), VodkaSource::GitHub);
        let release = picked.complete(&no_sums).expect("the digest settles it");
        assert_eq!(release.tag, "v0.5.5");
        assert_eq!(release.sha256, "a".repeat(64));
        assert_eq!(release.zip_size, 17_000_000);
        assert_eq!(release.published, "2026-12-05T10:11:12Z");
        assert_eq!(
            release.zip_url,
            "https://github.example/v0.5.5/vodka-win64.zip"
        );
        assert_eq!(release.source, VodkaSource::GitHub);
    }

    #[test]
    fn mirror_listing_reads_the_checksum_line_of_the_release() {
        let picked = pick_latest(None, Some(&mirror_json(true))).expect("a release");
        assert_eq!(picked.source(), VodkaSource::Mirror);
        let asked = RefCell::new(Vec::new());
        let release = picked
            .complete(&|source, url| {
                asked.borrow_mut().push((source, url.to_string()));
                Ok(format!("{SUMS_LINE}\n"))
            })
            .expect("the line settles it");
        assert_eq!(release.sha256, SUMS_HASH);
        assert_eq!(release.source, VodkaSource::Mirror);
        assert_eq!(
            asked.into_inner(),
            [(
                VodkaSource::Mirror,
                "https://mirror.example/v0.5.5/SHA256SUMS.txt".to_string()
            )]
        );
    }

    #[test]
    fn a_digest_less_github_release_reads_its_checksum_file_too() {
        let json = mirror_json(true).replace("mirror.example", "github.example");
        let release = pick_latest(Some(&json), None)
            .expect("a release")
            .complete(&|source, _| {
                assert_eq!(source, VodkaSource::GitHub);
                Ok(SUMS_LINE.to_string())
            })
            .expect("settled");
        assert_eq!(release.sha256, SUMS_HASH);
        assert_eq!(release.source, VodkaSource::GitHub);
    }

    #[test]
    fn the_mirror_is_used_when_github_gave_nothing_usable() {
        let mirror = mirror_json(true);
        for github in [
            None,
            Some("[]"),
            Some("not json"),
            // Only drafts, pre-releases and a release without the zip.
            Some(
                r#"[{"tag_name":"v9","draft":true,"assets":[{"name":"vodka-win64.zip","browser_download_url":"https://x/z"}]},
                    {"tag_name":"v8","prerelease":true,"assets":[{"name":"vodka-win64.zip","browser_download_url":"https://x/z"}]},
                    {"tag_name":"v7","assets":[{"name":"SHA256SUMS.txt","browser_download_url":"https://x/s"}]}]"#,
            ),
        ] {
            let picked = pick_latest(github, Some(&mirror)).expect("the mirror's release");
            assert_eq!(picked.source(), VodkaSource::Mirror, "{github:?}");
            assert_eq!(picked.tag(), "v0.5.5");
        }
        // GitHub with a release wins over the mirror.
        let picked = pick_latest(Some(&github_json()), Some(&mirror)).expect("a release");
        assert_eq!(picked.source(), VodkaSource::GitHub);
    }

    #[test]
    fn nothing_usable_anywhere_is_the_first_error() {
        assert_eq!(
            pick_latest(Some("[]"), Some("[]")).expect_err("no release"),
            ReleaseError::NoVodkaRelease
        );
        assert!(matches!(
            pick_latest(Some("nope"), Some("[]")).expect_err("not a list"),
            ReleaseError::Parse(_)
        ));
        // The mirror's own parse failure is told for the mirror.
        let error = pick_latest(None, Some("nope")).expect_err("not a list");
        assert!(
            matches!(&error, ReleaseError::Mirror(why) if why.contains(MIRROR_LABEL)),
            "{error:?}"
        );
        assert!(matches!(
            pick_latest(None, None).expect_err("nothing read"),
            ReleaseError::Network(_)
        ));
    }

    #[test]
    fn a_release_without_any_checksum_is_refused() {
        // No checksum file at all.
        let error = pick_latest(None, Some(&mirror_json(false)))
            .expect("a release")
            .complete(&no_sums)
            .expect_err("nothing to verify with");
        assert_eq!(error, ReleaseError::NoDigest(ZIP_NAME.to_string()));
        // A checksum file with no line for the zip, and one with two lines
        // that disagree.
        let disagreeing = format!("{SUMS_LINE}\n{}  vodka-win64.zip\n", "1".repeat(64));
        for text in [
            "a7d809ff99f24631cb1c5fc1fb583a1cd3e889ec0c46d1b867d0f00262e7e1f8  other.zip\n",
            disagreeing.as_str(),
            "",
        ] {
            let error = pick_latest(None, Some(&mirror_json(true)))
                .expect("a release")
                .complete(&|_, _| Ok(text.to_string()))
                .expect_err("not settled");
            assert_eq!(
                error,
                ReleaseError::NoDigest(ZIP_NAME.to_string()),
                "{text}"
            );
        }
        // A checksum file that cannot be read is that failure.
        let error = pick_latest(None, Some(&mirror_json(true)))
            .expect("a release")
            .complete(&|_, _| Err(ReleaseError::Http(404)))
            .expect_err("unreadable");
        assert_eq!(error, ReleaseError::Http(404));
        // A digest that is not a SHA-256 does not count.
        let json = github_json().replace(&format!("sha256:{}", "a".repeat(64)), "sha512:abc");
        let error = pick_latest(Some(&json), None)
            .expect("a release")
            .complete(&no_sums_found)
            .expect_err("no usable digest");
        assert_eq!(error, ReleaseError::NoDigest(ZIP_NAME.to_string()));
    }

    fn no_sums_found(_: VodkaSource, _: &str) -> Result<String, ReleaseError> {
        Ok(String::new())
    }

    #[test]
    fn the_checks_fall_back_from_github_to_the_mirror_only_when_they_must() {
        let sums = |_: VodkaSource, _: &str| Ok(SUMS_LINE.to_string());
        let mirror_asked = RefCell::new(0);
        let mirror = || {
            *mirror_asked.borrow_mut() += 1;
            Ok(mirror_json(true))
        };
        let no_home = || Err(ReleaseError::Http(403));
        // GitHub answers: the mirror is not asked.
        let release =
            latest_with(&|| Ok(github_json()), &no_home, &mirror, &sums).expect("GitHub's");
        assert_eq!(release.source, VodkaSource::GitHub);
        assert_eq!(*mirror_asked.borrow(), 0);
        // GitHub fails: the mirror's release.
        let release =
            latest_with(&|| Err(ReleaseError::Http(500)), &no_home, &mirror, &sums)
                .expect("the mirror's");
        assert_eq!(
            (release.source, release.sha256.as_str()),
            (VodkaSource::Mirror, SUMS_HASH)
        );
        // GitHub lists nothing: the mirror's release.
        let release = latest_with(&|| Ok("[]".to_string()), &no_home, &mirror, &sums)
            .expect("the mirror's");
        assert_eq!(release.source, VodkaSource::Mirror);
        // GitHub is blocked and VODKA's own server answers: its release, and
        // the mirror is not asked again.
        let asked = *mirror_asked.borrow();
        let release = latest_with(
            &|| Err(ReleaseError::Http(451)),
            &|| Ok(mirror_json(true)),
            &mirror,
            &sums,
        )
        .expect("the own server's");
        assert_eq!(
            (release.source, release.sha256.as_str()),
            (VodkaSource::Home, SUMS_HASH)
        );
        assert_eq!(*mirror_asked.borrow(), asked);
        // Both fail: GitHub's error.
        let error = latest_with(
            &|| Err(ReleaseError::Network("down".into())),
            &no_home,
            &|| Err(ReleaseError::Http(500)),
            &sums,
        )
        .expect_err("both failed");
        assert_eq!(error, ReleaseError::Network("down".into()));
        // The mirror has a release but no checksum can be settled: refused,
        // with GitHub's error.
        let error = latest_with(
            &|| Err(ReleaseError::Http(403)),
            &no_home,
            &|| Ok(mirror_json(false)),
            &sums,
        )
        .expect_err("unverified");
        assert_eq!(error, ReleaseError::Http(403));
    }

    #[test]
    fn decide_installs_updates_or_leaves_it() {
        let latest = VodkaRelease {
            tag: "v0.5.5".into(),
            published: String::new(),
            zip_url: String::new(),
            zip_size: 0,
            sha256: "a".repeat(64),
            source: VodkaSource::GitHub,
        };
        let installed = |tag: &str| VodkaInstalled {
            tag: tag.into(),
            sha256: String::new(),
            installed_at: 0,
        };
        assert_eq!(decide(None, &latest), VodkaAction::Install);
        assert_eq!(
            decide(Some(&installed("v0.5.4")), &latest),
            VodkaAction::Update
        );
        assert_eq!(
            decide(Some(&installed("v0.4.9")), &latest),
            VodkaAction::Update
        );
        assert_eq!(
            decide(Some(&installed("v0.5.5")), &latest),
            VodkaAction::UpToDate
        );
        assert_eq!(
            decide(Some(&installed("0.5.5")), &latest),
            VodkaAction::UpToDate
        );
        assert_eq!(
            decide(Some(&installed("v0.5.6")), &latest),
            VodkaAction::UpToDate
        );
    }

    #[test]
    fn failures_read_calmly() {
        for error in [
            ReleaseError::Network("timed out".into()),
            ReleaseError::RateLimited("try again in about 5 min".into()),
            ReleaseError::Http(500),
            ReleaseError::Parse("eof".into()),
            ReleaseError::Mirror("could not reach git.gtahub.st: refused".into()),
        ] {
            assert_eq!(calm_error(&error), UNREACHABLE, "{error:?}");
        }
        assert!(UNREACHABLE.contains("GitHub")
                && UNREACHABLE.contains(HOME_LABEL)
                && UNREACHABLE.contains(MIRROR_LABEL));
        assert_eq!(
            calm_error(&ReleaseError::NoVodkaRelease),
            "No VODKA release is available right now; try again later."
        );
        assert_eq!(
            calm_error(&ReleaseError::VodkaRunning),
            "VODKA is running: close the game and VODKA's settings app, then try again."
        );
        assert!(
            calm_error(&ReleaseError::NoDigest(ZIP_NAME.into())).contains("nothing was installed")
        );
        assert!(
            calm_error(&ReleaseError::DigestMismatch {
                expected: "a".into(),
                got: "b".into()
            })
            .contains("nothing was installed")
        );
        assert!(calm_error(&ReleaseError::NoVodkaExe).contains("nothing was changed"));
        assert!(calm_error(&ReleaseError::BadZip("x".into())).contains("nothing was changed"));
        assert_eq!(
            calm_error(&ReleaseError::Cancelled),
            "Cancelled; nothing was changed."
        );
        // Anything else is its own text.
        assert_eq!(
            calm_error(&ReleaseError::Io("disk full".into())),
            "disk full"
        );
    }

    // -- the marker and the saves identity -------------------------------------

    #[test]
    fn the_marker_round_trips_and_names_the_runner() {
        let home = tempfile::tempdir().expect("a temp dir");
        assert_eq!(read_installed(home.path()), None);
        assert_eq!(identity(home.path()), "vodka");
        let installed = VodkaInstalled {
            tag: "v0.5.5".into(),
            sha256: SUMS_HASH.into(),
            installed_at: 1_800_000_000,
        };
        write_marker(home.path(), &installed).expect("written");
        assert_eq!(read_installed(home.path()), Some(installed));
        assert_eq!(identity(home.path()), "vodka v0.5.5");
        // An unreadable marker says nothing.
        std::fs::write(home.path().join(MARKER_NAME), "tag = [").expect("garbage");
        assert_eq!(read_installed(home.path()), None);
        assert_eq!(identity(home.path()), "vodka");
        // A marker of an older launcher without the optional keys still reads.
        std::fs::write(home.path().join(MARKER_NAME), "tag = 'v0.5.4'\n").expect("short");
        assert_eq!(
            read_installed(home.path()).map(|i| (i.tag, i.sha256, i.installed_at)),
            Some(("v0.5.4".to_string(), String::new(), 0))
        );
    }

    // -- cards and runtimes ----------------------------------------------------

    #[test]
    fn nvidia_and_amd_cards_are_supported_while_intel_and_others_are_refused() {
        assert_eq!(supported(Some(GpuVendor::Nvidia)), Ok(()));
        assert_eq!(supported(Some(GpuVendor::Amd)), Ok(()));
        let intel = supported(Some(GpuVendor::Intel)).expect_err("Intel is refused");
        assert!(intel.contains("Intel Arc"), "{intel}");
        assert!(intel.contains("v0.7.0+"), "{intel}");
        assert_eq!(
            supported(Some(GpuVendor::Other)),
            Err(
                "VODKA runs on NVIDIA GeForce RTX and AMD Radeon (v0.7.0+, experimental) cards only."
                    .to_string()
            )
        );
        assert_eq!(
            supported(None),
            Err("No graphics card detected yet.".to_string())
        );

        assert!(!supports_amd_version("v0.5.5"));
        assert!(!supports_amd_version("v0.6.3"));
        assert!(!supports_amd_version("v0.6.99"));
        assert!(supports_amd_version("v0.7.0"));
        assert!(supports_amd_version("0.7.0"));
        assert!(supports_amd_version("v0.7.1"));
        assert!(supports_amd_version("v1.0.0"));

        let pre_rdna2 = supported_adapter(Some(GpuVendor::Amd), true, false)
            .expect_err("no mesh shaders");
        assert!(pre_rdna2.contains("Shader Model 6.6 and mesh shaders"), "{pre_rdna2}");
        let pascal = supported_adapter(Some(GpuVendor::Nvidia), false, false)
            .expect_err("no sm66 or mesh shaders");
        assert!(pascal.contains("Shader Model 6.6 and mesh shaders"), "{pascal}");
    }

    #[test]
    fn runtimes_are_ready_with_the_d3d12_core_dll() {
        let home = tempfile::tempdir().expect("a temp dir");
        assert!(!runtimes_ready(home.path()));
        let d3d12 = home.path().join("D3D12");
        std::fs::create_dir_all(&d3d12).expect("the folder");
        assert!(!runtimes_ready(home.path()), "the folder alone");
        // Other runtimes do not make D3D12 ready.
        std::fs::create_dir_all(home.path().join("dlss")).expect("dlss");
        std::fs::write(home.path().join("dlss").join("nvngx_dlss.dll"), b"x").expect("a dll");
        assert!(!runtimes_ready(home.path()));
        // A folder in the DLL's place is not the DLL.
        std::fs::create_dir_all(d3d12.join("D3D12Core.dll")).expect("a folder");
        assert!(!runtimes_ready(home.path()));
        std::fs::remove_dir(d3d12.join("D3D12Core.dll")).expect("removed");
        std::fs::write(d3d12.join("D3D12Core.dll"), b"MZ").expect("the dll");
        assert!(runtimes_ready(home.path()));
    }

    #[test]
    fn the_runtimes_command_runs_the_packages_script_from_the_home() {
        let home = PathBuf::from(r"D:\Games\vodka");
        let command = runtimes_command(&home);
        assert_eq!(command.get_program(), "powershell.exe");
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                r"D:\Games\vodka\scripts\get-runtimes.ps1",
                "-Destination",
                r"D:\Games\vodka",
            ]
        );
        assert_eq!(command.get_current_dir(), Some(home.as_path()));
    }

    #[test]
    fn a_logged_command_reports_its_exit_code_and_keeps_its_output() {
        let logs = tempfile::tempdir().expect("a temp dir");
        let run = |args: &[&str]| {
            let mut command = Command::new("cmd.exe");
            command.args(args);
            run_logged(command, logs.path().to_path_buf())
                .recv_timeout(Duration::from_secs(60))
                .expect("an outcome")
        };
        let outcome = run(&["/c", "echo out-line& echo err-line 1>&2"]);
        assert!(outcome.ok(), "{outcome:?}");
        let log = outcome.log.expect("a log");
        assert_eq!(log.parent(), Some(logs.path()));
        let name = log
            .file_name()
            .expect("a name")
            .to_string_lossy()
            .into_owned();
        assert!(
            name.starts_with("runtimes-") && name.ends_with(".log"),
            "{name}"
        );
        let text = std::fs::read_to_string(&log).expect("the log");
        assert!(
            text.contains("out-line") && text.contains("err-line"),
            "{text}"
        );
        assert!(
            text.lines()
                .next()
                .is_some_and(|line| line.contains("cmd.exe")),
            "{text}"
        );
        // Another exit code, and a second log beside the first.
        let outcome = run(&["/c", "exit 3"]);
        assert_eq!(outcome.exit_code, Some(3));
        assert!(!outcome.ok());
        assert_eq!(std::fs::read_dir(logs.path()).expect("logs").count(), 2);
        // A command that cannot start says why.
        let outcome = run_logged(
            Command::new("no-such-program-for-vodka.exe"),
            logs.path().to_path_buf(),
        )
        .recv_timeout(Duration::from_secs(60))
        .expect("an outcome");
        assert_eq!(outcome.exit_code, None);
        assert!(
            outcome
                .error
                .is_some_and(|why| why.contains("could not start"))
        );
    }

    // -- install ---------------------------------------------------------------

    /// A zip in `dir`: `(entry name, content)`; a name ending with `/` is a
    /// folder.
    fn make_zip(dir: &Path, name: &str, entries: &[(&str, &str)]) -> PathBuf {
        let path = dir.join(name);
        let mut writer = zip::ZipWriter::new(File::create(&path).expect("a zip"));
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

    /// A package of a version, flat like the real one.
    fn package(dir: &Path, version: &str) -> PathBuf {
        make_zip(
            dir,
            &format!("vodka-{version}.zip"),
            &[
                ("vodka.exe", &format!("MZ vodka {version}")),
                ("vodka-launcher.exe", &format!("MZ launcher {version}")),
                ("README.md", &format!("readme {version}")),
                ("scripts/", ""),
                ("scripts/get-runtimes.ps1", &format!("script {version}")),
                ("shader-replace/", ""),
                ("shader-replace/a.hlsl", &format!("shader {version}")),
                ("licenses/", ""),
                ("licenses/LICENSE.txt", "gpl"),
            ],
        )
    }

    fn release_of(zip: &Path, tag: &str) -> VodkaRelease {
        VodkaRelease {
            tag: tag.into(),
            published: String::new(),
            zip_url: "https://example.invalid/vodka-win64.zip".into(),
            zip_size: 0,
            sha256: sha256_file(zip).expect("a hash"),
            source: VodkaSource::GitHub,
        }
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
    }

    /// Every file under `dir` as (relative path with `/`, content), sorted.
    fn tree(dir: &Path) -> Vec<(String, String)> {
        fn walk(root: &Path, dir: &Path, into: &mut Vec<(String, String)>) {
            for entry in std::fs::read_dir(dir).expect("a folder").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(root, &path, into);
                } else {
                    let relative = path
                        .strip_prefix(root)
                        .expect("inside")
                        .to_string_lossy()
                        .replace('\\', "/");
                    into.push((relative, read(&path)));
                }
            }
        }
        let mut files = Vec::new();
        walk(dir, dir, &mut files);
        files.sort();
        files
    }

    #[test]
    fn a_first_install_unpacks_the_package_and_writes_the_marker() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let zip = package(dir.path(), "1");
        let release = release_of(&zip, "v0.5.5");
        let home = dir.path().join("home");
        let report =
            install_zip(&zip, &release, &home, &[], &Progress::default()).expect("installed");
        assert_eq!(report.files, 6);
        assert_eq!(
            report.entries,
            [
                "README.md",
                "licenses",
                "scripts",
                "shader-replace",
                "vodka-launcher.exe",
                "vodka.exe"
            ]
        );
        assert_eq!(read(&home.join("vodka.exe")), "MZ vodka 1");
        assert_eq!(
            read(&home.join("scripts").join("get-runtimes.ps1")),
            "script 1"
        );
        // The checksum is the one that was verified, the tag the release's.
        let installed = read_installed(&home).expect("a marker");
        assert_eq!(installed.tag, "v0.5.5");
        assert_eq!(installed.sha256, release.sha256);
        assert!(installed.installed_at > 1_700_000_000);
        assert_eq!(identity(&home), "vodka v0.5.5");
        // The working folders are gone and nothing else was left behind.
        let mut names: Vec<String> = std::fs::read_dir(&home)
            .expect("the home")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                ".emu-launcher-vodka.toml",
                "README.md",
                "licenses",
                "scripts",
                "shader-replace",
                "vodka-launcher.exe",
                "vodka.exe"
            ]
        );
    }

    #[test]
    fn a_changelog_names_its_newest_version() {
        assert_eq!(
            changelog_tag("# Changelog\n\n## 0.9.2 - Pacing\n\n## 0.9.1 - x\n").as_deref(),
            Some("v0.9.2")
        );
        assert_eq!(
            changelog_tag("## Unreleased\n### 1.0\n## v0.10.0\n").as_deref(),
            Some("v0.10.0")
        );
        assert_eq!(changelog_tag("# Changelog\n## Notes\n## 7\n"), None);
    }

    #[test]
    fn a_hand_downloaded_zip_needs_its_checksum_beside_it() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join("data")).expect("data");
        std::fs::write(home.join("data").join("save"), "mine").expect("a save");
        let zip = make_zip(
            dir.path(),
            "vodka-win64 (1).zip",
            &[
                ("vodka.exe", "MZ new"),
                ("CHANGELOG.md", "# Changelog\n\n## 0.9.3 - New\n"),
            ],
        );
        let install = |running: &[PathBuf]| {
            install_local(&zip, &home, running, &Progress::default())
        };
        let refused = ReleaseError::NoDigest(ZIP_NAME.into());
        // No checksum file, then one of another release: nothing is touched.
        assert_eq!(install(&[]).expect_err("no sums"), refused);
        std::fs::write(
            dir.path().join("SHA256SUMS.txt"),
            format!("{}  {ZIP_NAME}\n", "0".repeat(64)),
        )
        .expect("old sums");
        assert_eq!(install(&[]).expect_err("other sums"), refused);
        assert_eq!(calm_local_error(&refused), LOCAL_UNVERIFIED);
        assert!(!home.join(EXE_NAME).exists());
        // This release's, named as a browser names a second download.
        std::fs::write(
            dir.path().join("SHA256SUMS (1).txt"),
            format!("{}  {ZIP_NAME}\n", sha256_file(&zip).expect("a hash")),
        )
        .expect("sums");
        assert_eq!(
            install(&[home.join(EXE_NAME)]).expect_err("running"),
            ReleaseError::VodkaRunning
        );
        assert_eq!(install(&[]).expect("installed"), "v0.9.3");
        assert_eq!(read(&home.join(EXE_NAME)), "MZ new");
        assert_eq!(read(&home.join("data").join("save")), "mine");
        assert_eq!(read_installed(&home).expect("a marker").tag, "v0.9.3");
        assert!(zip.is_file(), "the user's download stays");
    }

    #[test]
    fn a_checksum_mismatch_installs_nothing_and_keeps_the_old_install() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("home");
        let old_zip = package(dir.path(), "1");
        let old = release_of(&old_zip, "v0.5.4");
        install_zip(&old_zip, &old, &home, &[], &Progress::default()).expect("the old one");
        let before = tree(&home);
        // The new zip is not the file the release lists.
        let new_zip = package(dir.path(), "2");
        let mut release = release_of(&new_zip, "v0.5.5");
        release.sha256 = "0".repeat(64);
        let error = install_zip(&new_zip, &release, &home, &[], &Progress::default())
            .expect_err("a mismatch");
        assert!(
            matches!(&error, ReleaseError::DigestMismatch { expected, .. } if *expected == "0".repeat(64)),
            "{error:?}"
        );
        assert_eq!(tree(&home), before);
        assert_eq!(identity(&home), "vodka v0.5.4");
        // Nothing to verify with is refused as well, on a fresh home too.
        release.sha256 = String::new();
        let fresh = dir.path().join("fresh");
        let error = install_zip(&new_zip, &release, &fresh, &[], &Progress::default())
            .expect_err("no checksum");
        assert_eq!(error, ReleaseError::NoDigest(ZIP_NAME.to_string()));
        assert!(!fresh.exists(), "nothing was made");
    }

    #[test]
    fn an_update_replaces_the_packages_entries_and_keeps_the_rest() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("home");
        let first = package(dir.path(), "1");
        install_zip(
            &first,
            &release_of(&first, "v0.5.4"),
            &home,
            &[],
            &Progress::default(),
        )
        .expect("the old one");
        // What the user and the runtimes script added, and a file the old
        // package had in a folder the new one no longer has.
        for (path, content) in [
            ("cache/shaders/a.bin", "compiled"),
            ("D3D12/D3D12Core.dll", "core"),
            ("D3D12/d3d12SDKLayers.dll", "layers"),
            ("dlss/nvngx_dlss.dll", "dlss"),
            ("dlss-int8/x.dll", "int8"),
            ("streamline/sl.interposer.dll", "sl"),
            ("mfg/MFGUnlocker.dll", "mfg"),
            ("fsr/loader.dll", "fsr"),
            ("xess/xess.dll", "xess"),
            ("SDL3.dll", "sdl"),
            ("data/7952987A/settings.ini", "vodka ini"),
            ("mods/my-mod/mod.ini", "mod"),
            ("logs/old.log", "log"),
            ("my-notes.txt", "mine"),
            ("scripts/my-extra.ps1", "an extra the zip does not have"),
        ] {
            let path = home.join(path);
            std::fs::create_dir_all(path.parent().expect("a folder")).expect("folder");
            std::fs::write(path, content).expect("a file");
        }
        let kept = tree(&home)
            .into_iter()
            .filter(|(path, _)| {
                !["vodka.exe", "vodka-launcher.exe", "README.md"].contains(&path.as_str())
                    && !path.starts_with("scripts/")
                    && !path.starts_with("shader-replace/")
                    && !path.starts_with("licenses/")
                    && path != ".emu-launcher-vodka.toml"
            })
            .collect::<Vec<_>>();
        assert!(kept.len() >= 12, "{kept:?}");
        // A new package that carries a cache folder of its own (never
        // written) and drops nothing else.
        let second = make_zip(
            dir.path(),
            "vodka-2.zip",
            &[
                ("vodka.exe", "MZ vodka 2"),
                ("vodka-launcher.exe", "MZ launcher 2"),
                ("scripts/get-runtimes.ps1", "script 2"),
                ("cache/from-the-zip.bin", "not wanted"),
                ("data/7952987A/settings.ini", "not wanted"),
            ],
        );
        let release = release_of(&second, "v0.5.5");
        let report =
            install_zip(&second, &release, &home, &[], &Progress::default()).expect("updated");
        assert_eq!(
            report.entries,
            ["scripts", "vodka-launcher.exe", "vodka.exe"]
        );
        assert_eq!(read(&home.join("vodka.exe")), "MZ vodka 2");
        assert_eq!(read(&home.join("vodka-launcher.exe")), "MZ launcher 2");
        assert_eq!(
            read(&home.join("scripts").join("get-runtimes.ps1")),
            "script 2"
        );
        // A replaced folder is the new one wholesale.
        assert!(!home.join("scripts").join("my-extra.ps1").exists());
        // Entries the new zip does not have stay (README.md, shader-replace
        // and licenses are the old package's own files, left as they were).
        assert_eq!(read(&home.join("README.md")), "readme 1");
        assert_eq!(
            read(&home.join("shader-replace").join("a.hlsl")),
            "shader 1"
        );
        // Everything of the user's and of the runtimes is as it was.
        for (path, content) in &kept {
            assert_eq!(&read(&home.join(path)), content, "{path}");
        }
        assert!(!home.join("cache").join("from-the-zip.bin").exists());
        assert_eq!(
            read(&home.join("data").join("7952987A").join("settings.ini")),
            "vodka ini"
        );
        assert_eq!(read_installed(&home).expect("a marker").tag, "v0.5.5");
        assert!(!home.join(STAGING_DIR).exists() && !home.join(OLD_DIR).exists());
        assert!(runtimes_ready(&home));
    }

    #[test]
    fn a_running_vodka_of_the_home_refuses_the_install() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("home");
        let first = package(dir.path(), "1");
        install_zip(
            &first,
            &release_of(&first, "v0.5.4"),
            &home,
            &[],
            &Progress::default(),
        )
        .expect("the old one");
        let before = tree(&home);
        let second = package(dir.path(), "2");
        let release = release_of(&second, "v0.5.5");
        for exe in ["vodka.exe", "vodka-launcher.exe"] {
            let running = [PathBuf::from(
                home.join(exe).to_string_lossy().to_uppercase(),
            )];
            let error = install_zip(&second, &release, &home, &running, &Progress::default())
                .expect_err("running");
            assert_eq!(error, ReleaseError::VodkaRunning, "{exe}");
            assert_eq!(tree(&home), before);
        }
        // Another folder's vodka.exe, or larp.exe, does not matter.
        let elsewhere = [
            dir.path().join("other").join("vodka.exe"),
            home.join("larp.exe"),
        ];
        install_zip(&second, &release, &home, &elsewhere, &Progress::default())
            .expect("not this home's");
        assert_eq!(read(&home.join("vodka.exe")), "MZ vodka 2");
    }

    #[test]
    fn a_bad_zip_installs_nothing_and_cleans_up() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("home");
        let first = package(dir.path(), "1");
        install_zip(
            &first,
            &release_of(&first, "v0.5.4"),
            &home,
            &[],
            &Progress::default(),
        )
        .expect("the old one");
        let before = tree(&home);
        // (zip name, its entries, what the failure has to be)
        type Bad<'a> = (&'a str, Vec<(&'a str, &'a str)>, fn(&ReleaseError) -> bool);
        let bad: [Bad; 4] = [
            (
                "no-exe.zip",
                vec![("README.md", "no vodka.exe in here")],
                |e| *e == ReleaseError::NoVodkaExe,
            ),
            (
                "escape.zip",
                vec![("vodka.exe", "MZ"), ("../escaped.txt", "out")],
                |e| matches!(e, ReleaseError::BadZip(_)),
            ),
            (
                "reserved.zip",
                vec![("vodka.exe", "MZ"), (".old/x.txt", "mine now")],
                |e| matches!(e, ReleaseError::BadZip(_)),
            ),
            (
                "marker.zip",
                vec![
                    ("vodka.exe", "MZ"),
                    (".emu-launcher-vodka.toml", "tag = 'v9'"),
                ],
                |e| matches!(e, ReleaseError::BadZip(_)),
            ),
        ];
        for (name, entries, is_expected) in bad {
            let zip = make_zip(dir.path(), name, &entries);
            let error = install_zip(
                &zip,
                &release_of(&zip, "v0.5.5"),
                &home,
                &[],
                &Progress::default(),
            )
            .expect_err(name);
            assert!(is_expected(&error), "{name}: {error:?}");
            assert_eq!(tree(&home), before, "{name}");
            assert!(!home.join(STAGING_DIR).exists() && !home.join(OLD_DIR).exists());
        }
        assert!(!dir.path().join("escaped.txt").exists());
        // A zip that is not a zip.
        let junk = dir.path().join("junk.zip");
        std::fs::write(&junk, "not a zip").expect("junk");
        let error = install_zip(
            &junk,
            &release_of(&junk, "v0.5.5"),
            &home,
            &[],
            &Progress::default(),
        )
        .expect_err("junk");
        assert!(matches!(error, ReleaseError::BadZip(_)), "{error:?}");
        assert_eq!(tree(&home), before);
        // A cancel stops before anything is replaced.
        let second = package(dir.path(), "2");
        let progress = Progress::default();
        progress.cancel();
        let error = install_zip(
            &second,
            &release_of(&second, "v0.5.5"),
            &home,
            &[],
            &progress,
        )
        .expect_err("cancelled");
        assert_eq!(error, ReleaseError::Cancelled);
        assert_eq!(tree(&home), before);
        assert!(!home.join(STAGING_DIR).exists());
    }

    #[test]
    fn a_failed_swap_puts_the_previous_install_back() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("home");
        let first = package(dir.path(), "1");
        install_zip(
            &first,
            &release_of(&first, "v0.5.4"),
            &home,
            &[],
            &Progress::default(),
        )
        .expect("the old one");
        std::fs::create_dir_all(home.join("D3D12")).expect("a runtime");
        std::fs::write(home.join("D3D12").join("D3D12Core.dll"), "core").expect("a dll");
        let before = tree(&home);
        let second = package(dir.path(), "2");
        let release = release_of(&second, "v0.5.5");
        // The n-th rename fails (a locked folder), for each n: the renames of
        // the swap are 2 per replaced entry (the old one aside, the new one
        // in) and one for the marker, 13 in all; the ones that put things
        // back work.
        for failing in 1..=14 {
            let calls = RefCell::new(0usize);
            let rename = |from: &Path, to: &Path| {
                let n = {
                    let mut calls = calls.borrow_mut();
                    *calls += 1;
                    *calls
                };
                if n == failing {
                    Err(std::io::Error::other("a locked folder"))
                } else {
                    std::fs::rename(from, to)
                }
            };
            let result =
                install_zip_with(&second, &release, &home, &[], &Progress::default(), &rename);
            if failing > 13 {
                // There is no 14th rename: it went through.
                result.expect("every rename worked");
                break;
            }
            let error = result.expect_err("a rename failed");
            assert!(error.to_string().contains("a locked folder"), "{error}");
            assert_eq!(tree(&home), before, "rename {failing} failing");
            assert_eq!(identity(&home), "vodka v0.5.4");
            assert!(
                !home.join(STAGING_DIR).exists() && !home.join(OLD_DIR).exists(),
                "rename {failing} failing"
            );
            assert!(!home.join(format!("{MARKER_NAME}.new")).exists());
        }
        assert_eq!(read(&home.join("vodka.exe")), "MZ vodka 2");
        assert_eq!(identity(&home), "vodka v0.5.5");
        assert!(runtimes_ready(&home));
    }

    #[test]
    fn a_swap_that_cannot_be_undone_keeps_the_old_files_and_says_where() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("home");
        let first = package(dir.path(), "1");
        install_zip(
            &first,
            &release_of(&first, "v0.5.4"),
            &home,
            &[],
            &Progress::default(),
        )
        .expect("the old one");
        let second = package(dir.path(), "2");
        let release = release_of(&second, "v0.5.5");
        // Nothing can be renamed after the first move: neither the new
        // entries in nor the old ones back.
        let calls = RefCell::new(0usize);
        let rename = |from: &Path, to: &Path| {
            let n = {
                let mut calls = calls.borrow_mut();
                *calls += 1;
                *calls
            };
            if n > 1 {
                Err(std::io::Error::other("a locked folder"))
            } else {
                std::fs::rename(from, to)
            }
        };
        let error = install_zip_with(&second, &release, &home, &[], &Progress::default(), &rename)
            .expect_err("stuck");
        let text = error.to_string();
        assert!(text.contains("could not all be put back"), "{text}");
        assert!(text.contains(OLD_DIR), "{text}");
        // The entry that was moved aside is still there to be restored by hand.
        assert!(home.join(OLD_DIR).is_dir());
        assert!(!home.join(STAGING_DIR).exists());
    }

    #[test]
    fn the_download_folder_and_new_home_are_cleaned_when_the_download_fails() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("home");
        // Nothing listens on this address: the download fails before a byte.
        let release = VodkaRelease {
            tag: "v0.5.5".into(),
            published: String::new(),
            zip_url: "http://127.0.0.1:9/vodka-win64.zip".into(),
            zip_size: 0,
            sha256: "a".repeat(64),
            source: VodkaSource::Mirror,
        };
        let error = install(&release, &home, &[], &Progress::default()).expect_err("no server");
        assert!(
            matches!(&error, ReleaseError::Mirror(why) if why.contains(MIRROR_LABEL)),
            "{error:?}"
        );
        assert!(!home.exists(), "a home made for the attempt is removed");
        // A home that was there keeps its files and loses only the working folder.
        std::fs::create_dir_all(&home).expect("a home");
        std::fs::write(home.join("mine.txt"), "mine").expect("a file");
        install(&release, &home, &[], &Progress::default()).expect_err("no server");
        assert_eq!(tree(&home), [("mine.txt".to_string(), "mine".to_string())]);
        assert!(!home.join(DOWNLOAD_DIR).exists());
        // Running refuses before any request.
        let running = [home.join(EXE_NAME)];
        assert_eq!(
            install(&release, &home, &running, &Progress::default()).expect_err("running"),
            ReleaseError::VodkaRunning
        );
    }

    // -- live (network): run by hand ---------------------------------------------

    /// Asks GitHub (and, failing that, the mirror) for the newest release:
    /// `EMU_LAUNCHER_VODKA_LIVE=1 cargo test -p emu-launcher
    /// vodka_live_check -- --ignored --nocapture`.
    #[test]
    #[ignore = "network; set EMU_LAUNCHER_VODKA_LIVE=1 and run with --ignored"]
    fn vodka_live_check() {
        if std::env::var_os("EMU_LAUNCHER_VODKA_LIVE").is_none() {
            return;
        }
        for (source, answer) in [
            (VodkaSource::GitHub, fetch_github_json()),
            (VodkaSource::Home, fetch_home_json()),
            (VodkaSource::Mirror, fetch_mirror_json()),
        ] {
            println!("{}: {:?}", source.label(), answer.map(|json| json.len()));
        }
        let release = check_latest().expect("the newest release");
        println!(
            "tag {} published {} source {} size {} sha256 {} url {}",
            release.tag,
            release.published,
            release.source.label(),
            release.zip_size,
            release.sha256,
            release.zip_url
        );
        assert!(release.tag.starts_with('v'), "{}", release.tag);
        assert_eq!(release.sha256.len(), 64, "{}", release.sha256);
        assert!(release.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
    }

    /// The home the by-hand install tests use: `EMU_LAUNCHER_VODKA_E2E_HOME`,
    /// never the launcher's own VODKA home.
    fn e2e_home() -> Option<PathBuf> {
        let home = PathBuf::from(std::env::var_os("EMU_LAUNCHER_VODKA_E2E_HOME")?);
        let own = crate::settings::base_dir().join("vodka");
        assert_ne!(
            home.to_string_lossy().to_lowercase(),
            own.to_string_lossy().to_lowercase(),
            "the e2e home must not be the launcher's own VODKA home"
        );
        Some(home)
    }

    /// Installs the real newest release into `EMU_LAUNCHER_VODKA_E2E_HOME`.
    #[test]
    #[ignore = "network; set EMU_LAUNCHER_VODKA_E2E_HOME=<temp dir> and run with --ignored"]
    fn vodka_install_e2e() {
        let Some(home) = e2e_home() else { return };
        let release = check_latest().expect("the newest release");
        let progress = Progress::default();
        let report = install(&release, &home, &[], &progress).expect("installed");
        println!(
            "installed {} from {}: {report:?}",
            release.tag,
            release.source.label()
        );
        assert!(home.join("vodka.exe").is_file());
        let marker = read_installed(&home).expect("a marker");
        assert_eq!(marker.tag, release.tag);
        assert_eq!(marker.sha256, release.sha256);
        assert!(home.join(MARKER_NAME).is_file());
        assert!(!home.join(DOWNLOAD_DIR).exists() && !home.join(STAGING_DIR).exists());
        assert_eq!(decide(Some(&marker), &release), VodkaAction::UpToDate);
    }

    /// Runs the installed package's runtimes script for the components in
    /// `EMU_LAUNCHER_VODKA_E2E_COMPONENTS` (e.g. `D3D12`) in
    /// `EMU_LAUNCHER_VODKA_E2E_HOME`, through [`runtimes_command`].
    #[test]
    #[ignore = "network; set EMU_LAUNCHER_VODKA_E2E_HOME and ..._COMPONENTS and run with --ignored"]
    fn vodka_runtimes_e2e() {
        let Some(home) = e2e_home() else { return };
        let Ok(components) = std::env::var("EMU_LAUNCHER_VODKA_E2E_COMPONENTS") else {
            return;
        };
        let mut command = runtimes_command(&home);
        command.arg("-Components").arg(&components);
        let logs = std::env::temp_dir().join("emu-launcher-vodka-e2e-logs");
        let outcome = run_logged(command, logs)
            .recv_timeout(Duration::from_secs(20 * 60))
            .expect("the script ended");
        println!("{outcome:?}");
        if let Some(log) = &outcome.log {
            println!("--- {} ---\n{}", log.display(), read(log));
        }
        assert!(outcome.ok(), "{outcome:?}");
        if components.to_lowercase().contains("d3d12") {
            assert!(runtimes_ready(&home));
        }
    }
}
