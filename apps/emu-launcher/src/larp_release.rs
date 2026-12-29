//! larp's official release zips: which one fits this PC, whether the
//! installed copy is current, and downloading, verifying and installing the
//! FULL package into larp's home. No UI here; the Setup tab and
//! `emu-launcher --setup-larp` both call [`run_setup`].
//!
//! Only the FULL zips are used (the UPDATE zips are partial, relative to the
//! previous release). The releases are read from larp's own server
//! (git.larpcity.xyz, which has a release first) and from GitHub, and merged
//! per tag. A download is checked against the SHA-256 the release lists for the
//! asset (GitHub's digest, else the release's checksum file, else a line of its
//! notes); an asset without one is refused.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// GitHub's list of larp's releases, newest first (one page holds them all
/// for now; GitHub gives at most 100).
pub const GITHUB_RELEASES_URL: &str =
    "https://api.github.com/repos/larpcity/larp/releases?per_page=100";

/// larp's own server's list of its releases, newest first (Gitea's API): read
/// page by page with `&page=N` ([`LARPCITY_PAGE_SIZE`] at most per page).
pub const LARPCITY_RELEASES_URL: &str =
    "https://git.larpcity.xyz/api/v1/repos/larpcity/larp/releases?limit=50";

/// GTA HUB's Forgejo mirror of larp's releases, newest first: same paging shape
/// as [`LARPCITY_RELEASES_URL`].
pub const GTAHUB_RELEASES_URL: &str =
    "https://git.gtahub.st/api/v1/repos/github/git.larpcity.xyz--larpcity--larp/releases?limit=50";

/// How many releases the server's page holds at most (its own limit): a
/// shorter page is the last one.
const LARPCITY_PAGE_SIZE: usize = 50;

/// How many pages of the server's list are read.
const LARPCITY_MAX_PAGES: usize = 3;

/// The file the launcher writes in larp's home after an install.
pub const MARKER_NAME: &str = ".emu-launcher-install.toml";

/// Top-level entries of the package an update never replaces when the home
/// already has them (the user's own data and edits).
const KEPT_FILES: [&str; 2] = ["options.ini", "controls.ini"];

/// Top-level names that are the user's: never written from a package.
const NEVER_TOUCHED: [&str; 5] = ["cache", "data", "logs", "game-dir.txt", VERSIONS_DIR];

/// The folder of larp's home where the versions an install replaced are kept.
pub const VERSIONS_DIR: &str = ".versions";

/// How many replaced versions are kept.
pub const KEEP_VERSIONS: usize = 3;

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
    /// A request to git.larpcity.xyz failed; the text says how, naming that
    /// server (the four above are told about GitHub).
    Remote { source: Source, why: String },
    /// No release has a FULL package for this build.
    NoRelease(Flavor),
    /// The asset has no usable SHA-256 (no digest, no checksum file or notes
    /// line that names it, or lines that disagree), so it cannot be verified.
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
    /// A request to VODKA's mirror failed; the text says how, naming that
    /// server ([`crate::vodka_release`]).
    Mirror(String),
    /// Vodka Continued has no stable Windows package.
    NoVodkaRelease,
    /// `vodka.exe` or `vodka-launcher.exe` of this home is running.
    VodkaRunning,
    /// The package lacks the expected VODKA executables.
    NoVodkaExe,
    /// No release of a port had a matching package.
    NoPortRelease(String),
    /// A port's executable is currently running in its home.
    PortRunning(String),
    /// The unpacked package did not contain its expected executable.
    MissingExe(String),
}

impl std::fmt::Display for ReleaseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReleaseError::Network(why) => write!(f, "could not reach GitHub: {why}"),
            ReleaseError::RateLimited(why) => write!(f, "GitHub is limiting requests: {why}"),
            ReleaseError::Http(code) => write!(f, "GitHub answered with HTTP {code}"),
            ReleaseError::Parse(why) => write!(f, "unexpected answer from GitHub: {why}"),
            ReleaseError::Remote { why, .. } => write!(f, "{why}"),
            ReleaseError::NoRelease(flavor) => write!(
                f,
                "larp has no release with a full package for the {} build",
                flavor.label()
            ),
            ReleaseError::NoDigest(asset) => write!(
                f,
                "no SHA-256 is listed for {asset}, so it cannot be verified; not installing it"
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
            ReleaseError::Mirror(why) => write!(f, "{why}"),
            ReleaseError::NoVodkaRelease => write!(
                f,
                "Vodka Continued has no stable release with a vodka-continued-win64.zip package"
            ),
            ReleaseError::VodkaRunning => write!(
                f,
                "VODKA is running; close the game and VODKA's launcher first"
            ),
            ReleaseError::NoVodkaExe => {
                write!(f, "the package is missing a required VODKA executable")
            }
            ReleaseError::NoPortRelease(name) => {
                write!(f, "{name} has no release with a matching package")
            }
            ReleaseError::PortRunning(name) => {
                write!(f, "{name} is running; close the game first")
            }
            ReleaseError::MissingExe(exe) => write!(f, "the package has no {exe}"),
        }
    }
}

impl std::error::Error for ReleaseError {}

pub(crate) fn io_error(what: &str, error: std::io::Error) -> ReleaseError {
    ReleaseError::Io(format!("{what}: {error}"))
}

/// Where a release (its listing, its checksum file, its package) comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// larp's own server, which has a release first.
    LarpCity,
    /// GTA HUB's Forgejo mirror of larp's releases.
    GtaHub,
    /// GitHub, the mirror, whose assets carry a digest.
    GitHub,
}

impl Source {
    /// The name shown to the user.
    pub fn label(self) -> &'static str {
        match self {
            Source::LarpCity => "git.larpcity.xyz",
            Source::GtaHub => "git.gtahub.st",
            Source::GitHub => "GitHub",
        }
    }
}

/// `error` as told for `source`: the GitHub variants already name GitHub, so
/// an error of the other source becomes [`ReleaseError::Remote`] with the same
/// words about that server instead (so a failure of git.larpcity.xyz never
/// says GitHub). Any other error is left as it is.
fn told_for(source: Source, error: ReleaseError) -> ReleaseError {
    if source == Source::GitHub {
        return error;
    }
    told_about(source.label(), error, |why| ReleaseError::Remote {
        source,
        why,
    })
}

/// `error` as told about the server called `label`: the four network errors
/// get words that name it, and `wrap` makes the error of that text; any other
/// error is left as it is.
pub(crate) fn told_about(
    label: &str,
    error: ReleaseError,
    wrap: impl FnOnce(String) -> ReleaseError,
) -> ReleaseError {
    let why = match error {
        ReleaseError::Network(why) => format!("could not reach {label}: {why}"),
        ReleaseError::RateLimited(why) => format!("{label} is limiting requests: {why}"),
        ReleaseError::Http(code) => format!("{label} answered with HTTP {code}"),
        ReleaseError::Parse(why) => format!("unexpected answer from {label}: {why}"),
        other => return other,
    };
    wrap(why)
}

// ---------------------------------------------------------------------------
// Builds and releases.

/// Which of larp's builds: the AMD one, the Intel Arc one or the standard one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Flavor {
    Amd,
    /// The Intel Arc build.
    Arc,
    Standard,
}

impl Flavor {
    pub fn label(self) -> &'static str {
        match self {
            Flavor::Amd => "AMD",
            Flavor::Arc => "Intel Arc",
            Flavor::Standard => "standard",
        }
    }

    /// Whether `name` is this build's FULL package: the AMD one ends with
    /// `-windows-amd-full.zip`; the Intel Arc one with `-windows-arc-full.zip`;
    /// the standard one with `-windows-nvidia-full.zip` (older releases) or
    /// `-windows-full.zip` (v1.2.0 on: one release for all cards, the plain
    /// Windows package is the standard build). Any case. Never the other
    /// builds', nor Linux's, nor an UPDATE zip.
    fn is_full_asset(self, name: &str) -> bool {
        let name = name.to_lowercase();
        match self {
            Flavor::Amd => name.ends_with("-windows-amd-full.zip"),
            Flavor::Arc => name.ends_with("-windows-arc-full.zip"),
            Flavor::Standard => {
                name.ends_with("-windows-nvidia-full.zip") || name.ends_with("-windows-full.zip")
            }
        }
    }
}

/// One asset of a GitHub or Gitea release listing (the two share these keys;
/// `digest` is GitHub's alone). Read by [`crate::vodka_release`] too.
#[derive(Debug, Deserialize)]
pub(crate) struct RawAsset {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) size: u64,
    #[serde(default)]
    pub(crate) browser_download_url: String,
    #[serde(default)]
    pub(crate) digest: Option<String>,
}

/// One release of a GitHub or Gitea listing.
#[derive(Debug, Deserialize)]
pub(crate) struct RawRelease {
    pub(crate) tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    pub(crate) prerelease: bool,
    #[serde(default)]
    pub(crate) draft: bool,
    #[serde(default)]
    pub(crate) published_at: Option<String>,
    #[serde(default)]
    html_url: String,
    /// The release notes.
    #[serde(default)]
    pub(crate) body: Option<String>,
    #[serde(default)]
    pub(crate) assets: Vec<RawAsset>,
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
/// and spaces ignored) is FULL, PARTIAL or NONE. Any case. Only the first line
/// of the notes that is such a shader-cache line decides: if its first word is
/// something else (an NVIDIA/AMD split, or prose such as `400 of 1110 programs
/// change`) the release says nothing, and the lines below it are not looked at
/// (a release candidate's notes repeat the sections of the earlier ones, whose
/// labels are not this release's). Lines that are not shader-cache lines are
/// skipped on the way to it.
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
        // The first shader-cache line is the answer, whatever its word is.
        return match word.as_str() {
            "full" => Some(ShaderCache::Full),
            "partial" => Some(ShaderCache::Partial),
            "none" => Some(ShaderCache::None),
            _ => None,
        };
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
    /// `published_at` as the source gives it (`2026-12-05T10:11:12Z`).
    pub published_at: String,
    /// The release's page.
    pub html_url: String,
    pub asset_name: String,
    pub size: u64,
    /// Where the package is downloaded from: the `source`'s own address.
    pub url: String,
    /// Which listing this release was taken from.
    pub source: Source,
    /// The lower-case SHA-256 of the asset: GitHub's digest, else the one in
    /// the release's checksum file, else the one in its notes.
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

/// What the sources listed in one check: each one's releases JSON, or `None`
/// for a source that was skipped or whose fetch failed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listings {
    /// git.larpcity.xyz's releases (its pages joined into one JSON list).
    pub larpcity: Option<String>,
    /// git.gtahub.st's releases (its pages joined into one JSON list).
    pub gtahub: Option<String>,
    /// GitHub's releases JSON.
    pub github: Option<String>,
    /// A line for each source that could not be read, for the log.
    pub problems: Vec<String>,
}

impl Listings {
    /// GitHub's list alone.
    pub fn github_only(json: impl Into<String>) -> Listings {
        Listings {
            github: Some(json.into()),
            ..Listings::default()
        }
    }
}

/// A release picked from the listings, whose checksum is not settled yet:
/// [`Picked::complete`] does that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picked {
    /// The release; its `sha256` stays empty until the checksum is settled.
    pub info: ReleaseInfo,
    /// The asset's digest, when its listing has one (GitHub's).
    digest: Option<String>,
    /// The release's checksum file (`SHA256SUMS.txt` or `sha256.txt`), when
    /// it has one.
    sums_url: Option<String>,
    /// The release notes.
    notes: String,
}

/// Whether an asset is a release's checksum file.
pub(crate) fn is_sums_file(name: &str) -> bool {
    let name = name.to_lowercase();
    name == "sha256sums.txt" || name == "sha256.txt"
}

/// What a text says about one asset's SHA-256.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Checksum {
    /// The (lower-case) hash every counting line gives.
    Found(String),
    /// Counting lines give different hashes.
    Conflict,
    /// No line counts.
    Nothing,
}

/// Whether `line` has `asset` in it as a whole file name (both lower-case):
/// not as the tail or head of a longer name (`x-larp-...zip`, `...zip.sig`).
fn names_asset(line: &str, asset: &str) -> bool {
    let file_char = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
    line.match_indices(asset).any(|(at, _)| {
        let before = line[..at].chars().next_back();
        let mut after = line[at + asset.len()..].chars();
        let next = after.next();
        before.is_none_or(|c| !(file_char(c) || c == '.'))
            && next.is_none_or(|c| {
                !(file_char(c) || (c == '.' && after.next().is_some_and(char::is_alphanumeric)))
            })
    })
}

/// The SHA-256 of `asset` in a checksum file or in release notes: a line counts
/// when it has the asset's exact file name (any case) and exactly one token of
/// 64 hex digits (a whole word; any case); the hash is that token, lower-cased.
/// `SHA256SUMS.txt` lines (`<hash>  <name>`, any line ending) and notes lines
/// (`<name>  <hash>`) read the same way. Lines that disagree are a
/// [`Checksum::Conflict`].
pub(crate) fn find_checksum(text: &str, asset: &str) -> Checksum {
    let asset = asset.to_lowercase();
    let mut found: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = line.to_lowercase();
        if !names_asset(&line, &asset) {
            continue;
        }
        let mut hashes = line
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|word| word.len() == 64 && word.bytes().all(|b| b.is_ascii_hexdigit()));
        if let (Some(hash), None) = (hashes.next(), hashes.next())
            && !found.iter().any(|known| known == hash)
        {
            found.push(hash.to_string());
        }
    }
    match found.len() {
        0 => Checksum::Nothing,
        1 => Checksum::Found(found.remove(0)),
        _ => Checksum::Conflict,
    }
}

impl Picked {
    /// The release with its SHA-256 settled, in this order: the asset's digest;
    /// the release's checksum file, read by `fetch_sums` (given the source and
    /// the file's address) only when there is no digest; a line of the
    /// release notes. Lines that disagree, or no hash at all, refuse the
    /// release with [`ReleaseError::NoDigest`]; a checksum file that could
    /// not be read is that error when the notes have nothing either.
    pub fn complete(
        self,
        fetch_sums: &dyn Fn(Source, &str) -> Result<String, ReleaseError>,
    ) -> Result<ReleaseInfo, ReleaseError> {
        let mut info = self.info;
        if let Some(digest) = self.digest {
            info.sha256 = digest;
            return Ok(info);
        }
        let refused = || ReleaseError::NoDigest(info.asset_name.clone());
        let mut unread = None;
        if let Some(url) = &self.sums_url {
            match fetch_sums(info.source, url) {
                Ok(text) => match find_checksum(&text, &info.asset_name) {
                    Checksum::Found(hash) => {
                        info.sha256 = hash;
                        return Ok(info);
                    }
                    Checksum::Conflict => return Err(refused()),
                    Checksum::Nothing => {}
                },
                Err(error) => unread = Some(error),
            }
        }
        match find_checksum(&self.notes, &info.asset_name) {
            Checksum::Found(hash) => {
                info.sha256 = hash;
                Ok(info)
            }
            Checksum::Conflict => Err(refused()),
            Checksum::Nothing => Err(unread.unwrap_or_else(refused)),
        }
    }
}

/// A qualifying release of one listing, as one entry of the merged list.
struct Candidate<'a> {
    release: &'a RawRelease,
    /// The index of the build's FULL asset in `release.assets`.
    package: usize,
    source: Source,
}

/// The non-draft releases of a listing with the FULL package of `flavor`, and
/// that package's place among their assets.
fn with_package(releases: &[RawRelease], flavor: Flavor) -> Vec<(&RawRelease, usize)> {
    releases
        .iter()
        .filter(|release| !release.draft)
        .filter_map(|release| {
            let package = release
                .assets
                .iter()
                .position(|asset| flavor.is_full_asset(&asset.name))?;
            Some((release, package))
        })
        .collect()
}

/// A source's listing parsed; a failure is told for that source.
fn parse_listing(json: &str, source: Source) -> Result<Vec<RawRelease>, ReleaseError> {
    serde_json::from_str(json)
        .map_err(|error| told_for(source, ReleaseError::Parse(error.to_string())))
}

/// Picks the release for `flavor` from the two sources' releases JSON (each
/// `None` when its fetch failed; a listing that does not parse counts as
/// failed too), without reading anything else: the checksum is settled by
/// [`Picked::complete`].
///
/// The listings are merged per tag: GitHub's entry wins for a tag when it
/// qualifies (it carries GitHub's digest and its CDN); git.larpcity.xyz's is
/// used for a tag GitHub does not have yet, or has without the build's FULL
/// package. Of a tag in both, the history has it once. Those that qualify are
/// the non-draft releases with the build's FULL package: for the AMD build a
/// `*-windows-amd-FULL.zip`, for Intel Arc a `*-windows-arc-FULL.zip`, for
/// the standard build a `*-windows-nvidia-FULL.zip` or (v1.2.0 on)
/// `*-windows-FULL.zip` ([`Flavor::is_full_asset`]). When `prereleases` is off
/// and the build has a qualifying release that is not a pre-release, only the
/// non-pre-releases are considered; with `prereleases` on, or for a build that
/// has no stable release at all (Intel Arc for now), all are. Of those the one
/// with the highest version ([`compare_versions`]) is picked; of equal ones the
/// first listed (a release only git.larpcity.xyz has comes before GitHub's),
/// so a release candidate listed before its final release loses to it. The
/// `history` is every one considered, as listed. Both listings failing is
/// GitHub's error.
pub fn pick_merged(
    github: Option<&str>,
    larpcity: Option<&str>,
    flavor: Flavor,
    prereleases: bool,
) -> Result<Picked, ReleaseError> {
    pick_merged_all(github, larpcity, None, flavor, prereleases)
}

/// Like [`pick_merged`], also taking GTA HUB's mirror listing as a third
/// source with per-tag priority `GitHub` > `LarpCity` > `GtaHub`.
pub fn pick_merged_all(
    github: Option<&str>,
    larpcity: Option<&str>,
    gtahub: Option<&str>,
    flavor: Flavor,
    prereleases: bool,
) -> Result<Picked, ReleaseError> {
    let mut github_error = None;
    let github = match github.map(|json| parse_listing(json, Source::GitHub)) {
        Some(Ok(list)) => Some(list),
        Some(Err(error)) => {
            github_error = Some(error);
            None
        }
        None => None,
    };
    let mut larpcity_error = None;
    let larpcity = match larpcity.map(|json| parse_listing(json, Source::LarpCity)) {
        Some(Ok(list)) => Some(list),
        Some(Err(error)) => {
            larpcity_error = Some(error);
            None
        }
        None => None,
    };
    let mut gtahub_error = None;
    let gtahub = match gtahub.map(|json| parse_listing(json, Source::GtaHub)) {
        Some(Ok(list)) => Some(list),
        Some(Err(error)) => {
            gtahub_error = Some(error);
            None
        }
        None => None,
    };
    if github.is_none() && larpcity.is_none() && gtahub.is_none() {
        return Err(github_error
            .or(larpcity_error)
            .or(gtahub_error)
            .unwrap_or(ReleaseError::NoRelease(flavor)));
    }
    let github = github.unwrap_or_default();
    let larpcity = larpcity.unwrap_or_default();
    let gtahub = gtahub.unwrap_or_default();
    let on_github = with_package(&github, flavor);
    let on_larpcity = with_package(&larpcity, flavor);
    let on_gtahub = with_package(&gtahub, flavor);
    // One entry per tag: GitHub > git.larpcity.xyz > git.gtahub.st.
    let mut merged: Vec<Candidate> = Vec::new();
    for &(release, package) in &on_gtahub {
        if !on_github
            .iter()
            .any(|(copy, _)| copy.tag_name == release.tag_name)
            && !on_larpcity
                .iter()
                .any(|(copy, _)| copy.tag_name == release.tag_name)
        {
            merged.push(Candidate {
                release,
                package,
                source: Source::GtaHub,
            });
        }
    }
    for &(release, package) in &on_larpcity {
        if !on_github
            .iter()
            .any(|(copy, _)| copy.tag_name == release.tag_name)
        {
            merged.push(Candidate {
                release,
                package,
                source: Source::LarpCity,
            });
        }
    }
    for &(release, package) in &on_github {
        merged.push(Candidate {
            release,
            package,
            source: Source::GitHub,
        });
    }
    let mut seen = std::collections::HashSet::new();
    merged.retain(|entry| {
        let release: &RawRelease = entry.release;
        seen.insert(release.tag_name.as_str())
    });
    let has_stable = merged.iter().any(|entry| !entry.release.prerelease);
    let considered: Vec<&Candidate> = merged
        .iter()
        .filter(|entry| prereleases || !has_stable || !entry.release.prerelease)
        .collect();
    let history: Vec<ReleaseNote> = considered
        .iter()
        .map(|entry| ReleaseNote {
            tag: entry.release.tag_name.clone(),
            shader: entry.release.body.as_deref().and_then(parse_shader_cache),
        })
        .collect();
    let best = considered.iter().copied().reduce(|best, entry| {
        if compare_versions(&entry.release.tag_name, &best.release.tag_name)
            == std::cmp::Ordering::Greater
        {
            entry
        } else {
            best
        }
    });
    let Some(Candidate {
        release,
        package,
        source,
    }) = best
    else {
        return Err(ReleaseError::NoRelease(flavor));
    };
    let asset = &release.assets[*package];
    Ok(Picked {
        info: ReleaseInfo {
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
            source: *source,
            sha256: String::new(),
            history,
        },
        digest: asset.digest.as_deref().and_then(parse_digest),
        sums_url: release
            .assets
            .iter()
            .find(|other| is_sums_file(&other.name) && !other.browser_download_url.is_empty())
            .map(|other| other.browser_download_url.clone()),
        notes: release.body.clone().unwrap_or_default(),
    })
}

/// Picks the release for `flavor` from GitHub's releases JSON alone and
/// without the network ([`pick_merged`] has the rules): an asset whose release
/// has no digest and no checksum line in its notes is refused with
/// [`ReleaseError::NoDigest`] (a checksum file is not read here).
pub fn pick_release(
    json: &str,
    flavor: Flavor,
    prereleases: bool,
) -> Result<ReleaseInfo, ReleaseError> {
    pick_merged(Some(json), None, flavor, prereleases)?.complete(&|_, _| Ok(String::new()))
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

/// The text at `url` (unauthenticated), asked for as `accept`; any failure is
/// told for `source`.
fn get_text(source: Source, url: &str, accept: &str) -> Result<String, ReleaseError> {
    get_text_told(url, accept, &|error| told_for(source, error))
}

/// [`get_text`] with the failure told by `told` (the errors are GitHub's
/// words until then).
pub(crate) fn get_text_told(
    url: &str,
    accept: &str,
    told: &dyn Fn(ReleaseError) -> ReleaseError,
) -> Result<String, ReleaseError> {
    let agent = agent(Duration::from_secs(30));
    let read = || {
        let mut response = agent
            .get(url)
            .header("User-Agent", user_agent())
            .header("Accept", accept)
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
    };
    read().map_err(told)
}

/// Downloads GitHub's releases JSON.
pub fn fetch_github_json() -> Result<String, ReleaseError> {
    get_text(
        Source::GitHub,
        GITHUB_RELEASES_URL,
        "application/vnd.github+json",
    )
}

/// Reads a paged list as `fetch_page` gives its pages (1, 2, ...) until one
/// holds fewer than a full page, or [`LARPCITY_MAX_PAGES`] were read, and
/// joins them into one JSON list. A page that fails or is no list fails it all.
fn join_pages(
    source: Source,
    fetch_page: &mut dyn FnMut(usize) -> Result<String, ReleaseError>,
) -> Result<String, ReleaseError> {
    let mut all: Vec<serde_json::Value> = Vec::new();
    for page in 1..=LARPCITY_MAX_PAGES {
        let text = fetch_page(page)?;
        let releases: Vec<serde_json::Value> = serde_json::from_str(&text)
            .map_err(|error| told_for(source, ReleaseError::Parse(error.to_string())))?;
        let count = releases.len();
        all.extend(releases);
        if count < LARPCITY_PAGE_SIZE {
            break;
        }
    }
    serde_json::to_string(&all)
        .map_err(|error| told_for(source, ReleaseError::Parse(error.to_string())))
}

/// Downloads a Gitea/Forgejo releases JSON list page by page for `source`.
fn fetch_gitea_json(source: Source, base_url: &str) -> Result<String, ReleaseError> {
    join_pages(source, &mut |page| {
        get_text(source, &format!("{base_url}&page={page}"), "application/json")
    })
}

/// Downloads git.larpcity.xyz's releases JSON, page by page.
pub fn fetch_larpcity_json() -> Result<String, ReleaseError> {
    fetch_gitea_json(Source::LarpCity, LARPCITY_RELEASES_URL)
}

/// Downloads git.gtahub.st's releases JSON mirror, page by page.
pub fn fetch_gtahub_json() -> Result<String, ReleaseError> {
    fetch_gitea_json(Source::GtaHub, GTAHUB_RELEASES_URL)
}

/// The listings of one check from what each source's fetch gave: a source that
/// failed is absent (with a line in `problems`); both failing is GitHub's
/// error.
#[cfg_attr(not(test), allow(dead_code))]
fn listings_of(
    github: Result<String, ReleaseError>,
    larpcity: Result<String, ReleaseError>,
) -> Result<Listings, ReleaseError> {
    if let (Err(error), Err(_)) = (&github, &larpcity) {
        return Err(error.clone());
    }
    let mut problems = Vec::new();
    let mut keep = |source: Source, result: Result<String, ReleaseError>| {
        result
            .map_err(|error| problems.push(format!("{}: {error}", source.label())))
            .ok()
    };
    let larpcity = keep(Source::LarpCity, larpcity);
    let github = keep(Source::GitHub, github);
    Ok(Listings {
        larpcity,
        gtahub: None,
        github,
        problems,
    })
}

/// Tries `git.larpcity.xyz`, then `git.gtahub.st`, then `GitHub`, stopping at
/// the first listing that succeeds. Records failed earlier sources in
/// `problems`; if all three fail, returns `git.larpcity.xyz`'s error.
fn listings_with_fallback(
    fetch_larpcity: &dyn Fn() -> Result<String, ReleaseError>,
    fetch_gtahub: &dyn Fn() -> Result<String, ReleaseError>,
    fetch_github: &dyn Fn() -> Result<String, ReleaseError>,
) -> Result<Listings, ReleaseError> {
    let mut problems = Vec::new();
    let larpcity_error = match fetch_larpcity() {
        Ok(json) => {
            return Ok(Listings {
                larpcity: Some(json),
                ..Listings::default()
            });
        }
        Err(error) => {
            problems.push(format!("{}: {error}", Source::LarpCity.label()));
            error
        }
    };
    match fetch_gtahub() {
        Ok(json) => {
            return Ok(Listings {
                gtahub: Some(json),
                problems,
                ..Listings::default()
            });
        }
        Err(error) => {
            problems.push(format!("{}: {error}", Source::GtaHub.label()));
        }
    }
    match fetch_github() {
        Ok(json) => Ok(Listings {
            github: Some(json),
            problems,
            ..Listings::default()
        }),
        Err(_) => Err(larpcity_error),
    }
}

/// Downloads larp's releases JSON from `git.larpcity.xyz`, falling back to
/// `git.gtahub.st` and then `GitHub` if an earlier source fails.
pub fn fetch_listings() -> Result<Listings, ReleaseError> {
    listings_with_fallback(&fetch_larpcity_json, &fetch_gtahub_json, &fetch_github_json)
}

/// A release's checksum file, read from its own source.
fn fetch_checksum_file(source: Source, url: &str) -> Result<String, ReleaseError> {
    get_text(source, url, "*/*")
}

/// The release of `flavor` the listings offer, its SHA-256 settled (the
/// release's checksum file is read when it has no digest); `prereleases`: see
/// [`pick_merged_all`].
pub fn latest_from(
    listings: &Listings,
    flavor: Flavor,
    prereleases: bool,
) -> Result<ReleaseInfo, ReleaseError> {
    pick_merged_all(
        listings.github.as_deref(),
        listings.larpcity.as_deref(),
        listings.gtahub.as_deref(),
        flavor,
        prereleases,
    )?
    .complete(&fetch_checksum_file)
}

/// Checks `git.larpcity.xyz`, `git.gtahub.st`, and `GitHub` in order, settling
/// each source's checksum before falling back so a partial outage (listing OK,
/// checksum fetch failed or no release) still falls through cleanly.
fn check_latest_with(
    flavor: Flavor,
    prereleases: bool,
    fetch_listing: &dyn Fn(Source) -> Result<String, ReleaseError>,
    fetch_sums: &dyn Fn(Source, &str) -> Result<String, ReleaseError>,
) -> Result<ReleaseInfo, ReleaseError> {
    let mut first_error = None;
    for source in [Source::LarpCity, Source::GtaHub, Source::GitHub] {
        let attempt = fetch_listing(source).and_then(|json| {
            let (github, larpcity, gtahub) = match source {
                Source::GitHub => (Some(json.as_str()), None, None),
                Source::LarpCity => (None, Some(json.as_str()), None),
                Source::GtaHub => (None, None, Some(json.as_str())),
            };
            pick_merged_all(github, larpcity, gtahub, flavor, prereleases)?.complete(fetch_sums)
        });
        match attempt {
            Ok(info) => return Ok(info),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    Err(first_error.unwrap_or(ReleaseError::NoRelease(flavor)))
}

/// The newest release of `flavor` listed by `git.larpcity.xyz` (falling back
/// to `git.gtahub.st` and `GitHub`; `prereleases`: see [`pick_merged_all`]).
pub fn check_latest(flavor: Flavor, prereleases: bool) -> Result<ReleaseInfo, ReleaseError> {
    check_latest_with(
        flavor,
        prereleases,
        &|source| match source {
            Source::LarpCity => fetch_larpcity_json(),
            Source::GtaHub => fetch_gtahub_json(),
            Source::GitHub => fetch_github_json(),
        },
        &fetch_checksum_file,
    )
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
/// (`larp v1.1.2-amd [AMD] - amd-test 3b2e99f ...`, or since v1.2.4
/// `LarpCity v1.2.4 - Windows NVIDIA (UPDATE)`): the tag is the word after the
/// first word, which is `larp` or `LarpCity` in any case; the build is AMD
/// when the tag contains `-amd` (`v1.1.12-amd`, `v1.1.12-amd.2`), or the line
/// has `[AMD]`, the word `AMD` (`LARP v1.2.0 (FULL — Windows AMD
/// (amd-test))`) or `amd-test`; else Intel Arc when the tag has the word `arc`
/// in any case (`v1.3.1-arc-rc.4`) or the line has the word `Arc` (`Windows
/// Intel Arc [Test]`); anything else is the standard build. Words are runs of
/// letters and digits, so `search` is no `arc`.
pub fn parse_build_txt(text: &str) -> Option<(String, Flavor)> {
    let line = text.lines().next()?.trim();
    let mut words = line.split_whitespace();
    let first = words.next()?;
    if !(first.eq_ignore_ascii_case("larp") || first.eq_ignore_ascii_case("larpcity")) {
        return None;
    }
    let tag = words.next()?.to_string();
    let amd = tag.to_lowercase().contains("-amd")
        || line.contains("[AMD]")
        || line
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| word == "AMD")
        || line.to_lowercase().contains("amd-test");
    let arc = tag
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word.eq_ignore_ascii_case("arc"))
        || line
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| word == "Arc");
    let build = if amd {
        Flavor::Amd
    } else if arc {
        Flavor::Arc
    } else {
        Flavor::Standard
    };
    Some((tag, build))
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

/// The pre-release marker of a word: its rank (`alpha` 0, `beta` 1, `pre` 2,
/// `rc` 3) and what follows the name, which must be digits or nothing
/// (`rc`, `rc2`; not `rcx` or `prerelease`). Any case.
fn pre_release_marker(word: &str) -> Option<(u8, &str)> {
    [("alpha", 0), ("beta", 1), ("pre", 2), ("rc", 3)]
        .into_iter()
        .find_map(|(name, rank)| {
            let head = word.get(..name.len())?;
            let tail = &word[name.len()..];
            (head.eq_ignore_ascii_case(name) && tail.bytes().all(|b| b.is_ascii_digit()))
                .then_some((rank, tail))
        })
}

/// The pre-release part of what follows a tag's leading numbers: its marker's
/// rank and number (`-rc.2` and `-rc2` are rank 3, number 2; a bare `rc` is
/// number 0), and the text without it. The first word that is a marker
/// counts; its number is its own digits, else the word after it when that is
/// only digits.
fn split_pre_release(rest: &str) -> (String, Option<(u8, u64)>) {
    // The words: runs of letters and digits; any other character separates.
    let mut words: Vec<(usize, usize)> = Vec::new();
    let mut start = None;
    for (at, c) in rest.char_indices() {
        match (c.is_ascii_alphanumeric(), start) {
            (true, None) => start = Some(at),
            (false, Some(from)) => {
                words.push((from, at));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(from) = start {
        words.push((from, rest.len()));
    }
    let mut cut = vec![false; words.len()];
    let mut found = None;
    let mut i = 0;
    while i < words.len() && found.is_none() {
        let (from, to) = words[i];
        if let Some((rank, digits)) = pre_release_marker(&rest[from..to]) {
            cut[i] = true;
            let mut number = digits.parse::<u64>().unwrap_or(0);
            if digits.is_empty()
                && let Some(&(next_from, next_to)) = words.get(i + 1)
                && rest[to..next_from].chars().count() == 1
                && rest[next_from..next_to].bytes().all(|b| b.is_ascii_digit())
            {
                cut[i + 1] = true;
                number = rest[next_from..next_to].parse().unwrap_or(0);
            }
            found = Some((rank, number));
        }
        i += 1;
    }
    let mut kept = String::with_capacity(rest.len());
    let mut at = 0;
    for (index, &(from, to)) in words.iter().enumerate() {
        if cut[index] {
            kept.push_str(&rest[at..from]);
            kept.push(' ');
            at = to;
        }
    }
    kept.push_str(&rest[at..]);
    (kept, found)
}

/// The numbers of a tag and its pre-release marker ([`split_pre_release`]).
fn tag_parts(tag: &str) -> (Vec<u64>, Option<(u8, u64)>) {
    let tag = tag.trim().trim_start_matches(['v', 'V']);
    let lead_len = tag
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(tag.len());
    let (lead, rest) = tag.split_at(lead_len);
    let (rest, pre_release) = split_pre_release(rest);
    let rest = rest.as_str();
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
    (key, pre_release)
}

/// The numbers of a tag: the leading dotted number, then the numbers that
/// follow a later separator (a hotfix). `v1.1.2-amd` is `[1, 1, 2]`,
/// `v1.1.12-amd.2` is `[1, 1, 12, 2]` (a hotfix of `v1.1.12-amd`, which is
/// `[1, 1, 12]`, the same as `v1.1.12`). The number of a pre-release marker
/// is none of them: `v1.2.6-rc.2` is `[1, 2, 6]` ([`compare_versions`] orders
/// it before `v1.2.6`).
pub fn version_key(tag: &str) -> Vec<u64> {
    tag_parts(tag).0
}

/// Whether a tag has a pre-release marker (`v1.3.1-rc.4`, `v1.3.1-amd-rc.4`,
/// `-beta.1`, `-alpha`, `-pre`; see [`compare_versions`]).
pub fn is_pre_release_tag(tag: &str) -> bool {
    tag_parts(tag).1.is_some()
}

/// Compares two tags by their numbers (missing numbers count as 0). Of two
/// tags with the same numbers, one with a pre-release marker (`-rc.2`,
/// `-rc2`, `-beta.1`, `-alpha`, `-pre`) comes before one without
/// (`v1.2.6-rc.2` < `v1.2.6`), and two markers compare by kind (alpha, beta,
/// pre, rc) and then by number. A hotfix number still counts first:
/// `v1.1.12-amd.2` > `v1.1.12-amd`.
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let ((a, pre_a), (b, pre_b)) = (tag_parts(a), tag_parts(b));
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
    match (pre_a, pre_b) {
        (None, None) => std::cmp::Ordering::Equal,
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(x), Some(y)) => x.cmp(&y),
    }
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

pub(crate) fn hex(bytes: &[u8]) -> String {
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

/// Downloads a release's package from its source into `downloads` (reusing a
/// zip that is already there and matches its SHA-256) and returns its path.
pub fn download(
    info: &ReleaseInfo,
    downloads: &Path,
    progress: &Progress,
) -> Result<PathBuf, ReleaseError> {
    let dest = downloads.join(&info.asset_name);
    if dest.is_file() && sha256_file(&dest).is_ok_and(|got| got == info.sha256) {
        return Ok(dest);
    }
    download_url(
        &info.url,
        info.size,
        &info.sha256,
        &dest,
        progress,
        &|error| told_for(info.source, error),
    )?;
    Ok(dest)
}

/// Downloads `url` to `dest` ([`stream_to_file`]: it is there only when its
/// SHA-256 is `sha256`); `size` is the total when the answer does not say,
/// and `told` words a failure for the server.
pub(crate) fn download_url(
    url: &str,
    size: u64,
    sha256: &str,
    dest: &Path,
    progress: &Progress,
    told: &dyn Fn(ReleaseError) -> ReleaseError,
) -> Result<(), ReleaseError> {
    let agent = agent(Duration::from_secs(60 * 60));
    let mut response = agent
        .get(url)
        .header("User-Agent", user_agent())
        .call()
        .map_err(|error| told(ReleaseError::Network(error.to_string())))?;
    let code = response.status().as_u16();
    if code != 200 {
        return Err(told(status_error(code, None)));
    }
    let total = response
        .headers()
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
        .unwrap_or(size);
    let mut reader = response.body_mut().as_reader();
    stream_to_file(&mut reader, total, dest, sha256, progress).map_err(told)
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
    /// The tag of the replaced version that was stored under `.versions`, so
    /// the user can switch back to it.
    pub kept_version: Option<String>,
    /// Why the replaced version was not stored (the install went through).
    pub keep_note: Option<String>,
}

/// The entry's path inside the package: the zip's own `enclosed_name` (which
/// refuses absolute and `..` paths) minus the leading `strip` folder, any case
/// (larp's packages have everything under `Larp/`; `None`: a flat zip, nothing
/// is stripped).
fn package_path_without(
    name: Option<PathBuf>,
    raw: &str,
    strip: Option<&str>,
) -> Result<Option<PathBuf>, ReleaseError> {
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
    if let (Some(first), Some(strip)) = (parts.peek(), strip)
        && first
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(strip)
    {
        parts.next();
    }
    let rest: PathBuf = parts.collect();
    Ok((!rest.as_os_str().is_empty()).then_some(rest))
}

/// Unpacks the zip into `staging` (made empty first), stripping `Larp/`.
fn unpack(zip_path: &Path, staging: &Path, progress: &Progress) -> Result<usize, ReleaseError> {
    unpack_without(zip_path, staging, progress, Some("larp"))
}

/// [`unpack`] with the leading folder that is stripped given (`None`: the
/// zip is flat and nothing is stripped).
pub(crate) fn unpack_without(
    zip_path: &Path,
    staging: &Path,
    progress: &Progress,
    strip: Option<&str>,
) -> Result<usize, ReleaseError> {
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
        let Some(relative) = package_path_without(entry.enclosed_name(), &raw, strip)? else {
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
///   `logs`, `game-dir.txt` or `.versions`;
/// - stores the version it replaces under `.versions` (see
///   [`kept_versions`]), unless it is the same tag or storing fails: the
///   install goes through either way ([`InstallReport::keep_note`]);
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
    let old_installed = read_installed(home);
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
    let outgoing = outgoing_version(&bin, old_installed.as_ref(), installed);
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
    let entries: Vec<std::fs::DirEntry> = std::fs::read_dir(&staging)
        .map_err(|e| io_error("reading the package", e))?
        .filter_map(Result::ok)
        .collect();
    // The version being replaced is stored under `.versions` (before the
    // loop below overwrites its top-level files). A failure here never stops
    // the install.
    let pending = match outgoing.as_ref().filter(|_| had_bin) {
        Some(_) => {
            let mut names: Vec<String> = entries
                .iter()
                .filter(|entry| {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
                    top_level_action(&name, is_dir, home.join(&name).exists()) == TopLevel::Write
                })
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect();
            names.push(MARKER_NAME.to_string());
            match stage_keep(home, &names) {
                Ok(dir) => Some(dir),
                Err(why) => {
                    report.keep_note = Some(why);
                    None
                }
            }
        }
        None => None,
    };
    let copied = (|| -> Result<(), ReleaseError> {
        for entry in &entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let target = home.join(&name);
            let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
            match top_level_action(&name, is_dir, target.exists()) {
                TopLevel::Skip => continue,
                TopLevel::Keep => {
                    report.kept.push(name);
                    continue;
                }
                TopLevel::Write => {}
            }
            if is_dir {
                copy_dir_all(&entry.path(), &target)
                    .map_err(|e| io_error("copying a folder", e))?;
            } else {
                std::fs::copy(entry.path(), &target).map_err(|e| io_error("copying a file", e))?;
            }
        }
        Ok(())
    })();
    if let Err(error) = copied {
        if let Some(pending) = &pending {
            let _ = std::fs::remove_dir_all(pending);
        }
        return Err(error);
    }
    // What is installed now is no "other version": a kept entry of the same
    // tag (left by an earlier switch) goes, before the new one is stored so it
    // does not count towards the limit.
    drop_kept_tag(home, &installed.tag);
    if let (Some(pending), Some(outgoing)) = (&pending, &outgoing) {
        match finish_keep(home, pending, &old_bin, outgoing) {
            Ok(tag) => report.kept_version = Some(tag),
            Err(why) => {
                let _ = std::fs::remove_dir_all(pending);
                report.keep_note = Some(why);
            }
        }
    }
    let _ = std::fs::remove_dir_all(&old_bin);
    let _ = std::fs::remove_dir_all(&staging);
    write_marker(home, installed)?;
    Ok(report)
}

// ---------------------------------------------------------------------------
// Kept versions.

/// The file in a kept version's folder that says what it is.
const VERSION_FILE: &str = "version.toml";
/// Where a store entry is put together before it gets its final name.
const PENDING_DIR: &str = ".pending";
/// The kept version's top-level files of the home (and its marker).
const FILES_DIR: &str = "files";

/// What `version.toml` of a kept version says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct VersionFile {
    tag: String,
    build: Flavor,
    /// Unix seconds (UTC) when it was stored.
    saved_at: u64,
    #[serde(default)]
    bytes: u64,
}

/// A version of larp the launcher replaced and kept, under
/// `<home>\.versions\<tag>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptVersion {
    pub tag: String,
    pub build: Flavor,
    /// Unix seconds (UTC) when it was stored.
    pub saved_at: u64,
    pub bytes: u64,
    pub path: PathBuf,
}

/// What an install does to the top-level entry `name` of the package.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TopLevel {
    /// Not copied (`bin` is swapped separately; the user's own entries and
    /// the store are never touched).
    Skip,
    /// An existing `options.ini` or `controls.ini`: kept as the user has it.
    Keep,
    /// Copied over the home's.
    Write,
}

fn top_level_action(name: &str, is_dir: bool, target_exists: bool) -> TopLevel {
    let lower = name.to_lowercase();
    if NEVER_TOUCHED.contains(&lower.as_str()) || lower == "bin" {
        TopLevel::Skip
    } else if !is_dir && KEPT_FILES.contains(&lower.as_str()) && target_exists {
        TopLevel::Keep
    } else {
        TopLevel::Write
    }
}

/// The version a replacement puts away.
struct Outgoing {
    tag: String,
    build: Flavor,
}

/// Seconds since the epoch of a UTC civil date and time.
pub fn unix_from_utc(year: i64, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second)
}

/// `(year, month, day, hour, minute, second)` of unix seconds, UTC.
pub fn utc_parts(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (
        year,
        month,
        day,
        (rest / 3600) as u32,
        (rest % 3600 / 60) as u32,
        (rest % 60) as u32,
    )
}

/// `YYYYMMDD-HHMMSS` (UTC) of unix seconds.
fn utc_stamp(secs: u64) -> String {
    let (y, mo, d, h, mi, s) = utc_parts(i64::try_from(secs).unwrap_or(0));
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
}

/// A tag as a folder name: letters, digits, `.`, `-`, `_` and `+` stay, the
/// rest becomes `_`; no leading dot, at most 64 characters.
fn folder_name(tag: &str) -> String {
    let mut name: String = tag
        .chars()
        .take(64)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if name.starts_with('.') {
        name.replace_range(..1, "_");
    }
    if name.is_empty() {
        name.push('_');
    }
    name
}

/// What an install of `incoming` over `current` replaces and has to store:
/// nothing without a `larp.exe` in `bin` or for the same tag; an unreadable
/// version gets the name `unknown-YYYYMMDD-HHMMSS`.
fn outgoing_version(
    bin: &Path,
    current: Option<&Installed>,
    incoming: &Installed,
) -> Option<Outgoing> {
    if !bin.join("larp.exe").is_file() {
        return None;
    }
    match current {
        Some(current) if current.tag == incoming.tag => None,
        Some(current) => Some(Outgoing {
            tag: current.tag.clone(),
            build: current.build,
        }),
        None => Some(Outgoing {
            tag: format!("unknown-{}", utc_stamp(crate::larp_update::unix_now())),
            build: incoming.build,
        }),
    }
}

fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => dir_size(&entry.path()),
            _ => entry.metadata().map_or(0, |meta| meta.len()),
        })
        .sum()
}

/// Copies the top-level `names` of the home that exist (files and folders)
/// into `to`.
fn copy_top_level(home: &Path, names: &[String], to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for name in names {
        let from = home.join(name);
        let target = to.join(name);
        if from.is_dir() {
            copy_dir_all(&from, &target)?;
        } else if from.is_file() {
            std::fs::copy(&from, &target)?;
        }
    }
    Ok(())
}

/// Starts a store entry: `<home>\.versions\.pending\files` with copies of the
/// home's top-level `names` that an install or switch is about to overwrite.
/// Returns the pending folder; the error is a short note.
fn stage_keep(home: &Path, names: &[String]) -> Result<PathBuf, String> {
    let pending = home.join(VERSIONS_DIR).join(PENDING_DIR);
    let _ = std::fs::remove_dir_all(&pending);
    let result = copy_top_level(home, names, &pending.join(FILES_DIR));
    match result {
        Ok(()) => Ok(pending),
        Err(error) => {
            let _ = std::fs::remove_dir_all(&pending);
            Err(format!("could not keep the old version: {error}"))
        }
    }
}

/// Completes a store entry: moves `old_bin` into `pending`, writes its
/// `version.toml`, gives it its name (replacing an entry of the same tag) and
/// keeps only the newest [`KEEP_VERSIONS`]. Returns the tag.
fn finish_keep(
    home: &Path,
    pending: &Path,
    old_bin: &Path,
    outgoing: &Outgoing,
) -> Result<String, String> {
    let fail = |what: &str, error: std::io::Error| {
        format!("could not keep the old version: {what}: {error}")
    };
    std::fs::rename(old_bin, pending.join("bin")).map_err(|e| fail("moving bin", e))?;
    let newest = kept_versions(home)
        .iter()
        .map(|kept| kept.saved_at)
        .max()
        .unwrap_or(0);
    // Strictly newer than every stored one, so "the newest" is always clear.
    let saved_at = crate::larp_update::unix_now().max(newest + 1);
    let file = VersionFile {
        tag: outgoing.tag.clone(),
        build: outgoing.build,
        saved_at,
        bytes: dir_size(pending),
    };
    let text =
        toml::to_string(&file).map_err(|e| format!("could not keep the old version: {e}"))?;
    std::fs::write(pending.join(VERSION_FILE), text)
        .map_err(|e| fail("writing version.toml", e))?;
    // An entry of the same tag, wherever it is, makes room.
    for kept in kept_versions(home) {
        if kept.tag == outgoing.tag && kept.path != pending {
            let _ = std::fs::remove_dir_all(&kept.path);
        }
    }
    let target = home.join(VERSIONS_DIR).join(folder_name(&outgoing.tag));
    let _ = std::fs::remove_dir_all(&target);
    std::fs::rename(pending, &target).map_err(|e| fail("naming the entry", e))?;
    prune_versions(home);
    Ok(outgoing.tag.clone())
}

/// Deletes the kept entry of `tag`, wherever it is stored.
fn drop_kept_tag(home: &Path, tag: &str) {
    for kept in kept_versions(home) {
        if kept.tag == tag {
            let _ = std::fs::remove_dir_all(&kept.path);
        }
    }
}

/// Deletes every kept version beyond the newest [`KEEP_VERSIONS`].
fn prune_versions(home: &Path) {
    for kept in kept_versions(home).into_iter().skip(KEEP_VERSIONS) {
        let _ = std::fs::remove_dir_all(&kept.path);
    }
}

/// The versions kept in `home`, the most recently saved first. A folder
/// without `bin\larp.exe` or a readable `version.toml` is not one.
pub fn kept_versions(home: &Path) -> Vec<KeptVersion> {
    let Ok(entries) = std::fs::read_dir(home.join(VERSIONS_DIR)) else {
        return Vec::new();
    };
    let mut list: Vec<KeptVersion> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            if !path.join("bin").join("larp.exe").is_file() {
                return None;
            }
            let text = std::fs::read_to_string(path.join(VERSION_FILE)).ok()?;
            let file: VersionFile = toml::from_str(&text).ok()?;
            Some(KeptVersion {
                tag: file.tag,
                build: file.build,
                saved_at: file.saved_at,
                bytes: file.bytes,
                path,
            })
        })
        .collect();
    list.sort_by(|a, b| b.saved_at.cmp(&a.saved_at).then_with(|| a.tag.cmp(&b.tag)));
    list
}

/// What a switch to a kept version did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SwitchReport {
    /// The version now installed.
    pub tag: String,
    /// The version that was installed before, when it could be read.
    pub from: Option<String>,
    /// The tag of the replaced version, stored so the user can switch back.
    pub kept_version: Option<String>,
    /// Why the replaced version was not stored (the switch went through).
    pub keep_note: Option<String>,
}

/// Puts the kept version `tag` in place of the installed one, without a
/// download:
///
/// - refuses while a larp.exe of this home runs and for a source clone;
/// - puts the installed version away as a kept version (so the user can go
///   forward again), swaps `bin\` by renames (put back if anything fails),
///   restores the kept version's top-level files and its marker, and removes
///   its store entry;
/// - never touches `options.ini`, `controls.ini`, `cache`, `data`, `logs` or
///   `game-dir.txt`.
pub fn switch_to_version(
    home: &Path,
    tag: &str,
    running_images: &[PathBuf],
) -> Result<SwitchReport, ReleaseError> {
    if home.join(".larp-root").is_file() {
        return Err(ReleaseError::SourceClone);
    }
    let own_exe = home.join("bin").join("larp.exe");
    if crate::settings::larp_ini::larp_busy(false, Some(&own_exe), running_images) {
        return Err(ReleaseError::LarpRunning);
    }
    let target = kept_versions(home)
        .into_iter()
        .find(|kept| kept.tag == tag)
        .ok_or_else(|| ReleaseError::Io(format!("larp {tag} is no longer kept")))?;
    let current = read_installed(home);
    if current.as_ref().is_some_and(|current| current.tag == tag) {
        return Err(ReleaseError::Io(format!("larp {tag} is already installed")));
    }
    let target_files = target.path.join(FILES_DIR);
    let target_bin = target.path.join("bin");
    let stored_names: Vec<String> = std::fs::read_dir(&target_files)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    let bin = home.join("bin");
    let old_bin = home.join(".old-bin");
    let incoming = Installed {
        tag: target.tag.clone(),
        build: target.build,
        asset: String::new(),
        sha256: String::new(),
        installed_at: 0,
    };
    let outgoing = outgoing_version(&bin, current.as_ref(), &incoming);
    let mut report = SwitchReport {
        tag: target.tag.clone(),
        from: current.as_ref().map(|current| current.tag.clone()),
        ..Default::default()
    };

    // The installed version's copies of what the switch overwrites.
    let mut names = stored_names.clone();
    names.push(MARKER_NAME.to_string());
    let pending = match &outgoing {
        Some(_) => match stage_keep(home, &names) {
            Ok(dir) => Some(dir),
            Err(why) => {
                report.keep_note = Some(why);
                None
            }
        },
        None => None,
    };
    let drop_pending = || {
        if let Some(pending) = &pending {
            let _ = std::fs::remove_dir_all(pending);
        }
    };

    // The swap of bin\.
    let _ = std::fs::remove_dir_all(&old_bin);
    let had_bin = bin.exists();
    if had_bin && let Err(error) = std::fs::rename(&bin, &old_bin) {
        drop_pending();
        return Err(io_error("moving the old bin folder aside", error));
    }
    if let Err(error) = std::fs::rename(&target_bin, &bin) {
        if had_bin {
            let _ = std::fs::rename(&old_bin, &bin);
        }
        drop_pending();
        return Err(io_error("putting the kept bin folder in place", error));
    }

    // Its top-level files and marker.
    let restored = (|| -> Result<(), ReleaseError> {
        for name in &stored_names {
            let from = target_files.join(name);
            let to = home.join(name);
            if from.is_dir() {
                copy_dir_all(&from, &to).map_err(|e| io_error("restoring a folder", e))?;
            } else {
                std::fs::copy(&from, &to).map_err(|e| io_error("restoring a file", e))?;
            }
        }
        if !stored_names.iter().any(|name| name == MARKER_NAME) {
            write_marker(home, &incoming)?;
        }
        Ok(())
    })();
    if let Err(error) = restored {
        // Back to what was: the kept bin returns to its entry, the old one
        // to its place, the overwritten files from their copies.
        let _ = std::fs::rename(&bin, &target_bin);
        if had_bin {
            let _ = std::fs::rename(&old_bin, &bin);
        }
        if let Some(pending) = &pending {
            let _ = copy_top_level(&pending.join(FILES_DIR), &names, home);
        }
        drop_pending();
        return Err(error);
    }

    // The entry is used up (its bin has moved out); the old version takes a
    // place of its own.
    let _ = std::fs::remove_dir_all(&target.path);
    if let (Some(pending), Some(outgoing)) = (&pending, &outgoing) {
        match finish_keep(home, pending, &old_bin, outgoing) {
            Ok(tag) => report.kept_version = Some(tag),
            Err(why) => {
                let _ = std::fs::remove_dir_all(pending);
                report.keep_note = Some(why);
            }
        }
    }
    let _ = std::fs::remove_dir_all(&old_bin);
    prune_versions(home);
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
    /// Release candidates (test builds) are offered for the build
    /// ([`pick_merged`]).
    pub prereleases: bool,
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
    /// A kept version was put back ([`switch_to_version`]).
    Restored {
        from: String,
        tag: String,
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
            Outcome::Restored { from, tag } if from.is_empty() => {
                format!("larp switched to {tag}")
            }
            Outcome::Restored { from, tag } => format!("larp switched from {from} to {tag}"),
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
/// `listings` are the releases lists of the two sources (`None`: fetch them
/// now). A `running_images` supplier tells which larp.exe processes run. Steps
/// are told to `log`.
pub fn run_setup(
    request: &SetupRequest,
    listings: Option<Listings>,
    running_images: &dyn Fn() -> Vec<PathBuf>,
    progress: &Progress,
    log: &mut dyn FnMut(&str),
) -> Result<Outcome, ReleaseError> {
    progress.set_stage(Stage::Checking);
    let listings = match listings {
        Some(listings) => listings,
        None => {
            log("asking git.larpcity.xyz for larp's releases (with git.gtahub.st and GitHub fallbacks)");
            fetch_listings()?
        }
    };
    for problem in &listings.problems {
        log(&format!("could not read the releases from {problem}"));
    }
    let latest = latest_from(&listings, request.flavor, request.prereleases)?;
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
    log(&format!(
        "verified: the SHA-256 is the one {} lists",
        latest.source.label()
    ));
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
    if let Some(kept) = &report.kept_version {
        log(&format!(
            "kept {kept} (the last {KEEP_VERSIONS} versions stay) so you can switch back"
        ));
    }
    if let Some(note) = &report.keep_note {
        log(note);
    }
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
        let info = pick_release(&releases_json(), Flavor::Amd, false).expect("a release");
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
        let info = pick_release(&releases_json(), Flavor::Standard, false).expect("a release");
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
            pick_release(json, Flavor::Standard, false),
            Err(ReleaseError::NoRelease(Flavor::Standard))
        );
        assert_eq!(
            pick_release("[]", Flavor::Amd, false),
            Err(ReleaseError::NoRelease(Flavor::Amd))
        );
        // Only prereleases: a build with no stable release at all is offered
        // its newest pre-release, with the opt-in off too.
        let pre = r#"[{"tag_name":"v9-rc","prerelease":true,"draft":false,"assets":[
            {"name":"larp-v9-windows-nvidia-FULL.zip","size":1,"browser_download_url":"u",
             "digest":"sha256:0000000000000000000000000000000000000000000000000000000000000000"}]}]"#;
        for prereleases in [false, true] {
            let info = pick_release(pre, Flavor::Standard, prereleases).expect("a release");
            assert_eq!(info.tag, "v9-rc", "{prereleases}");
            assert!(info.prerelease);
        }
        // A draft is no release for any opt-in.
        let draft = pre.replace(r#""draft":false"#, r#""draft":true"#);
        assert_eq!(
            pick_release(&draft, Flavor::Standard, true),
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
            let error = pick_release(&json, Flavor::Standard, false).expect_err("refused");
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
            pick_release(json, Flavor::Standard, false),
            Err(ReleaseError::NoDigest(_))
        ));
        assert!(matches!(
            pick_release("not json", Flavor::Amd, false),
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
        // The real first lines of the LarpCity packages (since v1.2.4).
        assert_eq!(
            parse_build_txt("LarpCity v1.2.4 - Windows NVIDIA (UPDATE)\nmore"),
            Some(("v1.2.4".to_string(), Flavor::Standard))
        );
        assert_eq!(
            parse_build_txt("LarpCity v1.2.4-amd - Windows AMD [Test] (FULL)\nmore"),
            Some(("v1.2.4-amd".to_string(), Flavor::Amd))
        );
        assert_eq!(
            parse_build_txt("larpcity v1.2.4 - Windows NVIDIA (FULL)"),
            Some(("v1.2.4".to_string(), Flavor::Standard)),
            "the first word is read in any case"
        );
        assert_eq!(
            parse_build_txt("LarpCity"),
            None,
            "a first word with no tag after it says nothing"
        );
        assert_eq!(
            parse_build_txt("LarpCityX v1.2.4"),
            None,
            "only the whole word counts"
        );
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

    /// A pre-release marker (`-rc.2`, `-rc2`, `-beta.1`, `-alpha`, `-pre`)
    /// sorts a tag before the same version without it; a hotfix number still
    /// sorts after.
    #[test]
    fn a_release_candidate_comes_before_its_final_release() {
        use std::cmp::Ordering::{Equal, Greater, Less};
        assert_eq!(compare_versions("v1.2.6-rc.1", "v1.2.6-rc.2"), Less);
        assert_eq!(compare_versions("v1.2.6-rc.2", "v1.2.6"), Less);
        assert_eq!(compare_versions("v1.2.6-rc.1", "v1.2.6"), Less);
        assert_eq!(compare_versions("v1.2.6", "v1.2.6-rc.2"), Greater);
        assert_eq!(compare_versions("v1.2.5", "v1.2.5-rc.1"), Greater);
        assert_eq!(compare_versions("v1.2.6-rc.2", "v1.2.5"), Greater);
        assert_eq!(compare_versions("v1.2.4", "v1.2.6-rc.2"), Less);
        assert_eq!(compare_versions("v1.2.6-rc.2", "v1.2.6-rc.10"), Less);
        assert_eq!(compare_versions("v1.2.6-rc.2", "v1.2.6-rc.2"), Equal);
        // The other spellings.
        assert_eq!(compare_versions("v1.2.6-rc2", "v1.2.6-rc.2"), Equal);
        assert_eq!(compare_versions("v1.2.6-RC.3", "v1.2.6-rc2"), Greater);
        assert_eq!(compare_versions("v1.2.6-rc", "v1.2.6-rc.1"), Less);
        assert_eq!(compare_versions("v1.2.6-beta.1", "v1.2.6-rc.1"), Less);
        assert_eq!(compare_versions("v1.2.6-alpha", "v1.2.6-beta"), Less);
        assert_eq!(compare_versions("v1.2.6-pre.3", "v1.2.6"), Less);
        assert_eq!(compare_versions("v1.2.6-pre2", "v1.2.6-pre.2"), Equal);
        assert_eq!(compare_versions("v1.2.6-beta.1", "v1.2.5"), Greater);
        // The marker's number is no number of the tag.
        assert_eq!(version_key("v1.2.6-rc.2"), [1, 2, 6]);
        assert_eq!(version_key("v1.2.6-rc2"), [1, 2, 6]);
        assert_eq!(version_key("v1.2.6-linux-rc.2"), [1, 2, 6]);
        // A word that only starts like a marker is none.
        assert_eq!(compare_versions("v1.2.6-prerelease", "v1.2.6"), Equal);
        assert_eq!(compare_versions("v1.2.6-rcx", "v1.2.6"), Equal);
        // Hotfixes keep their meaning.
        assert_eq!(version_key("v1.1.12-amd.2"), [1, 1, 12, 2]);
        assert_eq!(compare_versions("v1.1.12-amd.2", "v1.1.12-amd"), Greater);
        assert_eq!(compare_versions("v1.1.12-amd", "v1.1.12"), Equal);
        assert_eq!(compare_versions("v1.2.3-amd.2", "v1.2.3-amd.1"), Greater);
        assert_eq!(compare_versions("v1.2.3-amd.2", "v1.2.3-amd"), Greater);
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
            source: Source::GitHub,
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

    /// An installed release candidate is offered its next candidate and then
    /// its final release, and is never offered a downgrade.
    #[test]
    fn a_release_candidate_is_updated_to_its_final_release_and_never_downgraded() {
        let standard = |tag: &str| latest(tag, Flavor::Standard);
        let decision = |installed_tag: &str, latest_tag: &str| {
            decide(
                Some(&installed(installed_tag, Flavor::Standard)),
                &standard(latest_tag),
                Flavor::Standard,
            )
        };
        assert_eq!(decision("v1.2.6-rc.2", "v1.2.6"), Action::Update);
        assert_eq!(decision("v1.2.6-rc.1", "v1.2.6-rc.2"), Action::Update);
        assert_eq!(decision("v1.2.4", "v1.2.6-rc.2"), Action::Update);
        assert_eq!(decision("v1.2.6-rc.2", "v1.2.6-rc.2"), Action::UpToDate);
        assert_eq!(decision("v1.2.6", "v1.2.6-rc.2"), Action::UpToDate);
        // Pre-releases off: the newest stable release is older than the
        // installed candidate, which is not a reason to go back.
        assert_eq!(decision("v1.2.6-rc.2", "v1.2.4"), Action::UpToDate);
    }

    /// GitHub's list of larp's releases as it was (newest listed first), with
    /// the release candidates of v1.2.6 or without them: the standard
    /// builds' pre-releases v1.2.5-rc.1 and v1.2.5 (listed in that order),
    /// the stable v1.2.4, Linux and AMD tags, and an older stable release.
    fn real_releases(with_v126: bool) -> String {
        let release = |tag: &str, pre: bool, assets: &[&str]| {
            let assets: Vec<String> = assets
                .iter()
                .map(|name| {
                    format!(
                        r#"{{"name":"{name}","size":121000000,"browser_download_url":"https://example.invalid/{name}","digest":"sha256:{}"}}"#,
                        "a".repeat(64)
                    )
                })
                .collect();
            format!(
                r#"{{"tag_name":"{tag}","name":"larp {tag}","prerelease":{pre},"draft":false,"published_at":"2026-12-05T10:11:12Z","html_url":"https://example.invalid/releases/{tag}","assets":[{}]}}"#,
                assets.join(",")
            )
        };
        let windows = |tag: &str, pre: bool| {
            release(
                tag,
                pre,
                &[
                    &format!("larp-{tag}-windows-UPDATE.zip"),
                    &format!("larp-{tag}-windows-FULL.zip"),
                ],
            )
        };
        let linux = |tag: &str| release(tag, true, &[&format!("larp-{tag}-linux-FULL.tar.gz")]);
        let mut list = Vec::new();
        if with_v126 {
            list.push(windows("v1.2.6-rc.2", true));
            list.push(windows("v1.2.6-rc.1", true));
            list.push(linux("v1.2.6-linux-rc.2"));
            list.push(linux("v1.2.6-linux-rc.1"));
        }
        list.push(windows("v1.2.5-rc.1", true));
        list.push(windows("v1.2.5", true));
        list.push(windows("v1.2.4", false));
        list.push(release(
            "v1.2.4-linux",
            false,
            &["larp-v1.2.4-linux-FULL.tar.gz"],
        ));
        list.push(release(
            "v1.2.4-amd",
            true,
            &["larp-v1.2.4-amd-windows-amd-FULL.zip"],
        ));
        list.push(windows("v1.2.3", false));
        format!("[{}]", list.join(","))
    }

    /// The standard build is offered pre-releases only when asked; the
    /// highest version wins, not the first listed; the AMD build, with no
    /// stable release in this list, is offered its pre-release either way.
    #[test]
    fn the_standard_build_gets_pre_releases_when_asked_and_the_highest_version_wins() {
        let all = real_releases(true);
        // Off: the newest stable release.
        let stable = pick_release(&all, Flavor::Standard, false).expect("a release");
        assert_eq!(stable.tag, "v1.2.4");
        assert!(!stable.prerelease);
        assert_eq!(
            stable
                .history
                .iter()
                .map(|n| n.tag.as_str())
                .collect::<Vec<_>>(),
            ["v1.2.4", "v1.2.3"]
        );
        // On: the newest candidate.
        let newest = pick_release(&all, Flavor::Standard, true).expect("a release");
        assert_eq!(newest.tag, "v1.2.6-rc.2");
        assert!(newest.prerelease);
        assert_eq!(newest.asset_name, "larp-v1.2.6-rc.2-windows-FULL.zip");
        assert_eq!(newest.flavor, Flavor::Standard);
        // Every qualifying release, as listed (no Linux, no AMD tag).
        assert_eq!(
            newest
                .history
                .iter()
                .map(|n| n.tag.as_str())
                .collect::<Vec<_>>(),
            [
                "v1.2.6-rc.2",
                "v1.2.6-rc.1",
                "v1.2.5-rc.1",
                "v1.2.5",
                "v1.2.4",
                "v1.2.3"
            ]
        );
        // Without the candidates of v1.2.6, v1.2.5-rc.1 is listed before
        // v1.2.5: the final one is picked, not the first listed.
        let older = real_releases(false);
        let picked = pick_release(&older, Flavor::Standard, true).expect("a release");
        assert_eq!(picked.tag, "v1.2.5");
        assert_eq!(picked.asset_name, "larp-v1.2.5-windows-FULL.zip");
        assert_eq!(
            pick_release(&older, Flavor::Standard, false)
                .expect("a release")
                .tag,
            "v1.2.4"
        );
        // Linux tags are never picked (a list of only those has no release).
        let linux_only = r#"[{"tag_name":"v1.2.6-linux-rc.2","prerelease":true,"draft":false,"assets":[
            {"name":"larp-v1.2.6-linux-rc.2-linux-FULL.tar.gz","size":1,"browser_download_url":"https://example.invalid/x","digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}]}]"#;
        assert_eq!(
            pick_release(linux_only, Flavor::Standard, true),
            Err(ReleaseError::NoRelease(Flavor::Standard))
        );
        // The AMD build here has no stable release, only a pre-release: the
        // choice changes nothing, the pre-release is offered either way.
        for prereleases in [false, true] {
            let amd = pick_release(&all, Flavor::Amd, prereleases).expect("a release");
            assert_eq!(amd.tag, "v1.2.4-amd", "{prereleases}");
            assert_eq!(amd.asset_name, "larp-v1.2.4-amd-windows-amd-FULL.zip");
            assert_eq!(amd.history.len(), 1);
        }
        // A draft stays out, even with pre-releases on.
        let draft = r#"[{"tag_name":"v9.9.9","prerelease":true,"draft":true,"assets":[
            {"name":"larp-v9.9.9-windows-FULL.zip","size":1,"browser_download_url":"https://example.invalid/x","digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}]}]"#;
        assert_eq!(
            pick_release(draft, Flavor::Standard, true),
            Err(ReleaseError::NoRelease(Flavor::Standard))
        );
    }

    /// An asset without a digest is refused for the release that wins, with
    /// pre-releases on too.
    #[test]
    fn the_winning_release_without_a_digest_is_refused() {
        let json = r#"[{"tag_name":"v1.2.6-rc.2","prerelease":true,"draft":false,"assets":[
            {"name":"larp-v1.2.6-rc.2-windows-FULL.zip","size":1,"browser_download_url":"https://example.invalid/x","digest":null}]},
            {"tag_name":"v1.2.4","prerelease":false,"draft":false,"assets":[
            {"name":"larp-v1.2.4-windows-FULL.zip","size":1,"browser_download_url":"https://example.invalid/x","digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}]}]"#;
        assert_eq!(
            pick_release(json, Flavor::Standard, true),
            Err(ReleaseError::NoDigest(
                "larp-v1.2.6-rc.2-windows-FULL.zip".into()
            ))
        );
        assert_eq!(
            pick_release(json, Flavor::Standard, false)
                .expect("a release")
                .tag,
            "v1.2.4"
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

    fn install_version(dir: &Path, home: &Path, version: &str) -> InstallReport {
        let zip = full_package(dir, version, &[]);
        install_zip(&zip, home, &marker(version), &[], &Progress::default()).expect("installed")
    }

    fn read(path: PathBuf) -> String {
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    #[test]
    fn an_install_over_an_install_stores_the_version_it_replaced() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("larp");
        let first = install_version(dir.path(), &home, "v1.1.1-amd");
        assert_eq!((first.kept_version, first.keep_note), (None, None));
        assert!(
            !home.join(VERSIONS_DIR).exists(),
            "nothing to keep at first"
        );
        std::fs::write(home.join("options.ini"), "my options").expect("options");
        let second = install_version(dir.path(), &home, "v1.1.2-amd");
        assert_eq!(
            second.kept_version.as_deref(),
            Some("v1.1.1-amd"),
            "{:?}",
            second.keep_note
        );
        assert_eq!(second.keep_note, None);
        assert!(!home.join(".old-bin").exists() && !home.join(".staging").exists());
        let stored = home.join(VERSIONS_DIR).join("v1.1.1-amd");
        assert_eq!(read(stored.join("bin").join("larp.exe")), "MZ v1.1.1-amd");
        assert!(stored.join("bin/D3D12/D3D12Core.dll").is_file());
        // The top-level files the install overwrote, and the marker.
        let files = stored.join(FILES_DIR);
        assert_eq!(read(files.join("README.txt")), "readme v1.1.1-amd");
        assert!(read(files.join("BUILD.txt")).contains("v1.1.1-amd"));
        assert!(files.join("controls.example.ini").is_file());
        assert_eq!(
            toml::from_str::<Installed>(&read(files.join(MARKER_NAME))).expect("marker"),
            marker("v1.1.1-amd")
        );
        // Never the user's options.ini (kept in place by the install).
        assert!(!files.join("options.ini").exists());
        // version.toml and the list.
        let kept = kept_versions(&home);
        assert_eq!(kept.len(), 1);
        assert_eq!(
            (kept[0].tag.as_str(), kept[0].build, kept[0].path.as_path()),
            ("v1.1.1-amd", Flavor::Amd, stored.as_path())
        );
        assert!(kept[0].bytes > 0 && kept[0].saved_at > 1_700_000_000);
        let text = read(stored.join(VERSION_FILE));
        assert!(text.contains("tag = \"v1.1.1-amd\"") && text.contains("build = \"Amd\""));
        // The new install is in place.
        assert_eq!(read_installed(&home), Some(marker("v1.1.2-amd")));
        assert_eq!(read(home.join("bin").join("larp.exe")), "MZ v1.1.2-amd");
    }

    #[test]
    fn five_installs_leave_the_three_most_recent_versions() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("larp");
        for version in ["v1", "v2", "v3", "v4", "v5"] {
            install_version(dir.path(), &home, version);
        }
        let tags: Vec<String> = kept_versions(&home).into_iter().map(|k| k.tag).collect();
        assert_eq!(tags, ["v4", "v3", "v2"], "newest saved first");
        assert_eq!(KEEP_VERSIONS, 3);
        let mut folders: Vec<String> = std::fs::read_dir(home.join(VERSIONS_DIR))
            .expect("store")
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        folders.sort();
        assert_eq!(
            folders,
            ["v2", "v3", "v4"],
            "v1 and any pending folder are gone"
        );
        assert_eq!(read_installed(&home), Some(marker("v5")));
    }

    #[test]
    fn a_reinstall_of_the_same_tag_stores_nothing() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("larp");
        install_version(dir.path(), &home, "v1");
        let again = install_version(dir.path(), &home, "v1");
        assert_eq!((again.kept_version, again.keep_note), (None, None));
        assert!(kept_versions(&home).is_empty());
        assert!(!home.join(VERSIONS_DIR).exists());
        assert!(!home.join(".old-bin").exists());
    }

    #[test]
    fn an_unreadable_version_is_stored_as_unknown_with_a_date() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("larp");
        std::fs::create_dir_all(home.join("bin")).expect("bin");
        std::fs::write(home.join("bin").join("larp.exe"), "MZ mystery").expect("exe");
        let report = install_version(dir.path(), &home, "v1");
        let tag = report.kept_version.expect("stored");
        assert!(tag.starts_with("unknown-"), "{tag}");
        let stamp = tag.trim_start_matches("unknown-");
        assert!(
            stamp.len() == 15
                && stamp.as_bytes()[8] == b'-'
                && stamp.chars().filter(char::is_ascii_digit).count() == 14,
            "{stamp}"
        );
        assert_eq!(kept_versions(&home).len(), 1);
    }

    #[test]
    fn the_utc_stamp_is_the_calendar_date_and_time() {
        assert_eq!(utc_stamp(0), "19700101-000000");
        assert_eq!(utc_stamp(1_785_000_000), "20260725-172000");
        for secs in [0_i64, 951_782_400, 1_785_000_123, 4_102_444_799] {
            let (y, mo, d, h, mi, s) = utc_parts(secs);
            assert_eq!(unix_from_utc(y, mo, d, h, mi, s), secs);
        }
        assert_eq!(utc_parts(951_782_400).0, 2000);
        assert_eq!(folder_name("v1.2.0-amd"), "v1.2.0-amd");
        assert_eq!(folder_name("../x\\y:z"), "_._x_y_z");
        assert_eq!(folder_name("..").len(), 2);
        assert!(!folder_name("..").starts_with('.'));
    }

    /// Lays the user's own things in a home.
    fn user_things(home: &Path) {
        for dir in ["cache", "data/7952987A", "logs"] {
            std::fs::create_dir_all(home.join(dir)).expect("dir");
        }
        std::fs::write(home.join("cache/shaders.bin"), "cache").expect("cache");
        std::fs::write(home.join("data/7952987A/settings.ini"), "mine").expect("data");
        std::fs::write(home.join("logs/run.log"), "log").expect("log");
        std::fs::write(home.join("game-dir.txt"), "D:\\Games\\Example").expect("game dir");
        std::fs::write(home.join("controls.ini"), "my controls").expect("controls");
        std::fs::write(home.join("options.ini"), "my options").expect("options");
    }

    fn assert_user_things(home: &Path) {
        assert_eq!(read(home.join("cache/shaders.bin")), "cache");
        assert_eq!(read(home.join("data/7952987A/settings.ini")), "mine");
        assert_eq!(read(home.join("logs/run.log")), "log");
        assert_eq!(read(home.join("game-dir.txt")), "D:\\Games\\Example");
        assert_eq!(read(home.join("controls.ini")), "my controls");
        assert_eq!(read(home.join("options.ini")), "my options");
    }

    #[test]
    fn switching_swaps_the_bins_stores_the_current_one_and_restores_the_marker() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("larp");
        install_version(dir.path(), &home, "v1");
        user_things(&home);
        install_version(dir.path(), &home, "v2");
        install_version(dir.path(), &home, "v3");
        assert_user_things(&home);
        let tags = |home: &Path| -> Vec<String> {
            kept_versions(home).into_iter().map(|k| k.tag).collect()
        };
        assert_eq!(tags(&home), ["v2", "v1"]);

        let report = switch_to_version(&home, "v1", &[]).expect("switched");
        assert_eq!(report.tag, "v1");
        assert_eq!(report.from.as_deref(), Some("v3"));
        assert_eq!(report.kept_version.as_deref(), Some("v3"));
        assert_eq!(report.keep_note, None);
        assert_eq!(read_installed(&home), Some(marker("v1")));
        assert_eq!(read(home.join("bin").join("larp.exe")), "MZ v1");
        assert_eq!(read(home.join("README.txt")), "readme v1");
        assert!(read(home.join("BUILD.txt")).contains("v1"));
        // v1 is used up, v3 is kept, v2 stays.
        assert_eq!(tags(&home), ["v3", "v2"]);
        assert_eq!(
            read(home.join(VERSIONS_DIR).join("v3/bin/larp.exe")),
            "MZ v3"
        );
        assert!(
            !home.join(".old-bin").exists() && !home.join(VERSIONS_DIR).join(".pending").exists()
        );
        assert_user_things(&home);

        // And forward again.
        let forward = switch_to_version(&home, "v3", &[]).expect("forward");
        assert_eq!(forward.kept_version.as_deref(), Some("v1"));
        assert_eq!(read_installed(&home), Some(marker("v3")));
        assert_eq!(read(home.join("bin").join("larp.exe")), "MZ v3");
        assert_eq!(read(home.join("README.txt")), "readme v3");
        assert_eq!(tags(&home), ["v1", "v2"]);
        assert_user_things(&home);

        // What is gone, or already installed, is refused with no change.
        assert!(matches!(
            switch_to_version(&home, "v9", &[]),
            Err(ReleaseError::Io(_))
        ));
        assert!(matches!(
            switch_to_version(&home, "v3", &[]),
            Err(ReleaseError::Io(_))
        ));
        assert_eq!(read_installed(&home), Some(marker("v3")));
    }

    #[test]
    fn a_switch_is_refused_while_larp_runs_and_for_a_source_clone() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("larp");
        install_version(dir.path(), &home, "v1");
        install_version(dir.path(), &home, "v2");
        let running = vec![PathBuf::from(
            home.join("bin")
                .join("larp.exe")
                .to_string_lossy()
                .to_uppercase(),
        )];
        let before = list_files(&home);
        assert_eq!(
            switch_to_version(&home, "v1", &running),
            Err(ReleaseError::LarpRunning)
        );
        assert_eq!(list_files(&home), before);
        // Another larp.exe elsewhere does not matter.
        let elsewhere = vec![PathBuf::from(r"D:\other\larp.exe")];
        assert!(switch_to_version(&home, "v1", &elsewhere).is_ok());
        let clone = dir.path().join("clone");
        std::fs::create_dir_all(&clone).expect("clone");
        std::fs::write(clone.join(".larp-root"), "").expect("marker");
        assert_eq!(
            switch_to_version(&clone, "v1", &[]),
            Err(ReleaseError::SourceClone)
        );
    }

    #[test]
    fn a_failed_switch_puts_everything_back() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("larp");
        install_version(dir.path(), &home, "v1");
        install_version(dir.path(), &home, "v2");
        // A stored folder where the home has a file: restoring it fails.
        let stored_readme = home
            .join(VERSIONS_DIR)
            .join("v1")
            .join(FILES_DIR)
            .join("README.txt");
        std::fs::remove_file(&stored_readme).expect("remove");
        std::fs::create_dir_all(&stored_readme).expect("a folder in its place");
        std::fs::write(stored_readme.join("x"), "x").expect("x");
        let error = switch_to_version(&home, "v1", &[]).expect_err("fails");
        assert!(matches!(error, ReleaseError::Io(_)), "{error}");
        assert_eq!(read_installed(&home), Some(marker("v2")));
        assert_eq!(read(home.join("bin").join("larp.exe")), "MZ v2");
        assert_eq!(read(home.join("README.txt")), "readme v2");
        assert!(!home.join(".old-bin").exists());
        assert!(!home.join(VERSIONS_DIR).join(".pending").exists());
        let kept = kept_versions(&home);
        assert_eq!(kept.len(), 1, "v1 is still kept: {:?}", list_files(&home));
        assert_eq!(read(kept[0].path.join("bin").join("larp.exe")), "MZ v1");
    }

    #[test]
    fn reinstalling_the_installed_tag_drops_its_kept_entry() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("larp");
        install_version(dir.path(), &home, "vA");
        install_version(dir.path(), &home, "vB");
        switch_to_version(&home, "vA", &[]).expect("back to A");
        let tags = |home: &Path| -> Vec<String> {
            kept_versions(home).into_iter().map(|k| k.tag).collect()
        };
        assert_eq!(tags(&home), ["vB"]);
        // B comes again from a package: A is stored, B is no longer "other".
        let report = install_version(dir.path(), &home, "vB");
        assert_eq!(report.kept_version.as_deref(), Some("vA"));
        assert_eq!(tags(&home), ["vA"]);
        assert_eq!(read_installed(&home), Some(marker("vB")));
        assert!(kept_versions(&home).iter().all(|k| k.tag != "vB"));
        assert!(!home.join(VERSIONS_DIR).join("vB").exists());
    }

    #[test]
    fn the_users_files_and_the_store_are_never_overwritten_by_a_package() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("larp");
        install_version(dir.path(), &home, "v1");
        install_version(dir.path(), &home, "v2");
        let before = kept_versions(&home);
        let zip = make_zip(
            dir.path(),
            "odd.zip",
            &[
                ("Larp/bin/larp.exe", "MZ odd"),
                ("Larp/.versions/v1/version.toml", "evil"),
                ("Larp/.versions/x.txt", "evil"),
            ],
        );
        install_zip(&zip, &home, &marker("v3"), &[], &Progress::default()).expect("installed");
        assert!(!home.join(VERSIONS_DIR).join("x.txt").exists());
        let after = kept_versions(&home);
        assert_eq!(after.len(), 2, "v2 joined v1");
        assert!(after.iter().any(|k| k.tag == "v1"), "{before:?} {after:?}");
        assert!(read(home.join(VERSIONS_DIR).join("v1/version.toml")).contains("tag = \"v1\""));
    }

    #[test]
    fn kept_versions_ignores_junk() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("larp");
        let store = home.join(VERSIONS_DIR);
        // No store at all.
        assert!(kept_versions(&home).is_empty());
        let make = |name: &str, exe: bool, toml: Option<&str>| {
            let folder = store.join(name);
            std::fs::create_dir_all(folder.join("bin")).expect("folder");
            if exe {
                std::fs::write(folder.join("bin").join("larp.exe"), "MZ").expect("exe");
            }
            if let Some(text) = toml {
                std::fs::write(folder.join(VERSION_FILE), text).expect("toml");
            }
        };
        let good = |tag: &str, at: u64| {
            format!("tag = \"{tag}\"\nbuild = \"Standard\"\nsaved_at = {at}\nbytes = 5\n")
        };
        make("good-old", true, Some(&good("v1", 100)));
        make("good-new", true, Some(&good("v2", 200)));
        make("no-exe", false, Some(&good("v3", 300)));
        make("no-toml", true, None);
        make("bad-toml", true, Some("tag = "));
        make(
            "wrong-build",
            true,
            Some("tag = \"v4\"\nbuild = \"Other\"\nsaved_at = 1\n"),
        );
        std::fs::write(store.join("stray.txt"), "x").expect("stray");
        let kept = kept_versions(&home);
        let tags: Vec<&str> = kept.iter().map(|k| k.tag.as_str()).collect();
        assert_eq!(tags, ["v2", "v1"], "newest saved first");
        assert_eq!(
            (kept[0].build, kept[0].bytes, kept[0].saved_at),
            (Flavor::Standard, 5, 200)
        );
    }

    #[test]
    fn a_failure_to_store_still_installs() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("larp");
        install_version(dir.path(), &home, "v1");
        user_things(&home);
        // `.versions` is a file: no folder can be made in it.
        std::fs::write(home.join(VERSIONS_DIR), "in the way").expect("a file");
        let report = install_version(dir.path(), &home, "v2");
        assert_eq!(report.kept_version, None);
        let note = report.keep_note.expect("a note");
        assert!(note.contains("could not keep the old version"), "{note}");
        assert_eq!(read_installed(&home), Some(marker("v2")));
        assert_eq!(read(home.join("bin").join("larp.exe")), "MZ v2");
        assert!(!home.join(".old-bin").exists() && !home.join(".staging").exists());
        assert_eq!(read(home.join(VERSIONS_DIR)), "in the way");
        assert!(kept_versions(&home).is_empty());
        assert_user_things(&home);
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
            prereleases: false,
            downloads: downloads.clone(),
        };
        let mut log = Vec::new();
        let outcome = run_setup(
            &request,
            Some(Listings::github_only(json.clone())),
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
            Some(Listings::github_only(json.clone())),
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
                Some(Listings::github_only(json)),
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
            prereleases: false,
            downloads: root.join("downloads"),
        };
        let progress = Progress::default();
        let latest = check_latest(Flavor::Amd, false).expect("the latest release");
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
            prereleases: false,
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
        let info = pick_release(&json, Flavor::Amd, false).expect("a release");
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

    /// Only the first line of the notes that is a shader-cache line decides:
    /// from v1.3.0 on the notes say it in prose, and each candidate's notes
    /// repeat the sections of the earlier candidates further down, whose
    /// labels are not this release's.
    #[test]
    fn only_the_first_shader_cache_line_of_the_notes_decides() {
        // The real lines of v1.3.1-amd-rc.4, in the order of its notes: the
        // first says it in prose, the later ones are rc.2's and rc.1's.
        let amd_rc4 = [
            r#"> - **Shader cache impact against `v1.3.1-amd-rc.3`:** 400 of 1110 translated shader programs change, so the first start after updating is slower once. Coming from v1.3.0 or older, all shaders are translated again once."#,
            r#"Everything of rc.2 is in rc.3: one crash fix, more figures in the memory lines, and docs. **Shader cache impact against `v1.3.1-amd-rc.2`: NONE** for the shaders: every translated program is byte-identical to rc.2's"#,
            r#"- **Shader cache impact against `v1.3.1-amd-rc.1`: NONE.** Nothing is translated again."#,
        ]
        .join("\n");
        assert_eq!(parse_shader_cache(&amd_rc4), None);
        // The first line of v1.3.1-amd-rc.3 (its own, in prose) and of
        // v1.3.1-arc-rc.1 (a plain FULL).
        let amd_rc3 = r#"> - **Shader cache impact: one re-translation, no pipeline rebuilt.** See below. The numbers are against `v1.3.0`, as for rc.1; from rc.1: NONE; from rc.2: NONE."#;
        assert_eq!(parse_shader_cache(amd_rc3), None);
        let arc_rc1 = r#"> - **Shader cache impact: FULL on Intel Arc** against `v1.3.0-arc-rc.1` (67 of 1,110 programs change). See below."#;
        assert_eq!(parse_shader_cache(arc_rc1), Some(ShaderCache::Full));
        // A later NONE does not turn a prose or a FULL line into one, and a
        // later FULL does not either.
        assert_eq!(
            parse_shader_cache(&format!("{arc_rc1}\n{amd_rc4}\nShader cache impact: NONE")),
            Some(ShaderCache::Full)
        );
        assert_eq!(
            parse_shader_cache(&format!("{amd_rc3}\nShader cache impact: FULL")),
            None
        );
        // Lines that are no shader-cache line are skipped on the way to it.
        assert_eq!(
            parse_shader_cache(&format!(
                "Fixes.\nThe shader cache is kept: FULL is not needed.\nShader cache impact vs v1.3.0\n{arc_rc1}"
            )),
            Some(ShaderCache::Full)
        );
        // From rc.3 to rc.4 the pop-up says nothing about shaders: rc.4's
        // notes do not give a plain label.
        let history = [ReleaseNote {
            tag: "v1.3.1-amd-rc.4".into(),
            shader: parse_shader_cache(&amd_rc4),
        }];
        assert_eq!(shader_line(&history, "v1.3.1-amd-rc.3"), None);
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
        let info = pick_release(&json, Flavor::Amd, false).expect("a release");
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

    /// The merged check (git.larpcity.xyz and GitHub) and the decision for an
    /// installed state read (only read) from the marker file named by
    /// `EMU_LAUNCHER_MARKER`, with the release-candidate choice off and on.
    /// Run with `--ignored --nocapture`.
    #[test]
    #[ignore = "asks git.larpcity.xyz and GitHub for larp's releases; reads the marker named by EMU_LAUNCHER_MARKER"]
    fn the_real_decision_for_an_installed_marker() {
        let Some(path) = std::env::var_os("EMU_LAUNCHER_MARKER") else {
            eprintln!("skipped: EMU_LAUNCHER_MARKER is not set");
            return;
        };
        let text = std::fs::read_to_string(&path).expect("the marker");
        let installed: Installed = toml::from_str(&text).expect("a marker");
        println!(
            "INSTALLED tag={} build={:?} pre-release={}",
            installed.tag,
            installed.build,
            is_pre_release_tag(&installed.tag)
        );
        let listings = fetch_listings().expect("the releases lists");
        println!(
            "LISTS git.larpcity.xyz={} GitHub={} problems={:?}",
            listings.larpcity.is_some(),
            listings.github.is_some(),
            listings.problems
        );
        for prereleases in [false, true] {
            let latest =
                latest_from(&listings, installed.build, prereleases).expect("the latest release");
            println!(
                "LATEST prereleases={prereleases} tag={} source={} asset={} size={} sha256={} history={:?}",
                latest.tag,
                latest.source.label(),
                latest.asset_name,
                latest.size,
                latest.sha256,
                latest
                    .history
                    .iter()
                    .map(|n| (n.tag.as_str(), n.shader))
                    .collect::<Vec<_>>()
            );
            let action = decide(Some(&installed), &latest, installed.build);
            println!(
                "ACTION prereleases={prereleases} {action:?} -> {}",
                latest.tag
            );
            println!(
                "SHADER LINE prereleases={prereleases} {:?}",
                shader_line(&latest.history, &installed.tag)
            );
        }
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
        let standard = pick_release(&json, Flavor::Standard, false).expect("a release");
        assert_eq!(standard.tag, "v1.2.0");
        assert_eq!(standard.asset_name, "larp-v1.2.0-windows-FULL.zip");
        assert_eq!(standard.sha256, "5".repeat(64));
        let amd = pick_release(&json, Flavor::Amd, false).expect("a release");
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
        let found = pick_release(older_only, Flavor::Standard, false).expect("a release");
        assert_eq!(found.asset_name, "larp-v1.1.12-windows-nvidia-full.zip");
        assert_eq!(
            pick_release(older_only, Flavor::Amd, false),
            Err(ReleaseError::NoRelease(Flavor::Amd))
        );
        // Linux packages and UPDATE zips are no package for either build.
        let linux_only = r#"[{"tag_name":"v1.2.0","prerelease":false,"draft":false,"assets":[
            {"name":"larp-v1.2.0-linux-FULL.zip","size":1,"browser_download_url":"u","digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
            {"name":"larp-v1.2.0-windows-UPDATE.zip","size":1,"browser_download_url":"u","digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
            {"name":"larp-v1.2.0-windows-amd-UPDATE.zip","size":1,"browser_download_url":"u","digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}]}]"#;
        for flavor in [Flavor::Standard, Flavor::Amd] {
            assert_eq!(
                pick_release(linux_only, flavor, false),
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

    /// Every build's newest release from the live servers (read only). Run
    /// with `--ignored --nocapture`.
    #[test]
    #[ignore = "asks git.larpcity.xyz and GitHub for larp's releases"]
    fn the_real_latest_release_for_both_builds() {
        for flavor in [Flavor::Standard, Flavor::Amd, Flavor::Arc] {
            let latest = check_latest(flavor, false).expect("the latest release");
            println!(
                "LATEST {:?}: {} source={} asset={} size={} sha256={}",
                flavor,
                latest.tag,
                latest.source.label(),
                latest.asset_name,
                latest.size,
                latest.sha256
            );
        }
    }

    // -- two sources, Intel Arc and the pre-release rule -----------------------------------

    /// The SHA-256 of an asset's name, standing in for the asset's own hash.
    fn name_hash(name: &str) -> String {
        hex(&Sha256::digest(name.as_bytes()))
    }

    /// One release as a listing of `source` gives it: GitHub's assets carry a
    /// digest, git.larpcity.xyz's do not; `sums` adds a `SHA256SUMS.txt`
    /// asset; `body` is the release notes.
    fn listed(
        source: Source,
        tag: &str,
        pre: bool,
        assets: &[&str],
        sums: bool,
        body: &str,
    ) -> String {
        let host = match source {
            Source::GitHub => "https://github.com/larpcity/larp/releases/download",
            Source::LarpCity => "https://git.larpcity.xyz/larpcity/larp/releases/download",
            Source::GtaHub => {
                "https://git.gtahub.st/github/git.larpcity.xyz--larpcity--larp/releases/download"
            }
        };
        let mut parts: Vec<String> = assets
            .iter()
            .map(|name| {
                let digest = match source {
                    Source::GitHub => format!(r#","digest":"sha256:{}""#, name_hash(name)),
                    Source::LarpCity | Source::GtaHub => String::new(),
                };
                format!(
                    r#"{{"name":"{name}","size":121000000,"browser_download_url":"{host}/{tag}/{name}"{digest}}}"#
                )
            })
            .collect();
        if sums {
            parts.push(format!(
                r#"{{"name":"SHA256SUMS.txt","size":400,"browser_download_url":"{host}/{tag}/SHA256SUMS.txt"}}"#
            ));
        }
        format!(
            r#"{{"tag_name":"{tag}","name":"{tag}","prerelease":{pre},"draft":false,"published_at":"2026-12-10T10:00:00Z","html_url":"https://example.invalid/{tag}","body":{},"assets":[{}]}}"#,
            serde_json::to_string(body).expect("json"),
            parts.join(",")
        )
    }

    /// The tags and asset names of one release-candidate round: Linux, Intel
    /// Arc, AMD and standard.
    fn round_assets(round: &str) -> [(String, String); 4] {
        [
            (
                format!("v1.3.1-linux-rc.{round}"),
                format!("larp-v1.3.1-linux-rc.{round}-linux-FULL.zip"),
            ),
            (
                format!("v1.3.1-arc-rc.{round}"),
                format!("larp-v1.3.1-arc-rc.{round}-windows-arc-FULL.zip"),
            ),
            (
                format!("v1.3.1-amd-rc.{round}"),
                format!("larp-v1.3.1-amd-rc.{round}-windows-amd-FULL.zip"),
            ),
            (
                format!("v1.3.1-rc.{round}"),
                format!("larp-v1.3.1-rc.{round}-windows-FULL.zip"),
            ),
        ]
    }

    /// The list as it was on 2026-12-10 (newest first), as `source` gives it:
    /// four release candidate rounds with a release per card each (the
    /// fourth with a SHA256SUMS.txt), a test release with an UPDATE zip only,
    /// an Intel Arc release candidate of v1.3.0 and the stable v1.3.0 with
    /// six packages in one release.
    fn the_list_of_2026_12_10(source: Source) -> String {
        let mut list: Vec<String> = Vec::new();
        for round in ["4", "3", "2", "1"] {
            for (tag, asset) in round_assets(round) {
                list.push(listed(source, &tag, true, &[&asset], round == "4", ""));
            }
            if round == "3" {
                list.push(listed(
                    source,
                    "v1.3.1-rc.3-test1",
                    true,
                    &["larp-v1.3.1-rc.3-test1-windows-nvidia-UPDATE.zip"],
                    false,
                    "",
                ));
            }
        }
        list.push(listed(
            source,
            "v1.3.0-arc-rc.1",
            true,
            &["larp-v1.3.0-arc-rc.1-windows-arc-FULL.zip"],
            false,
            "",
        ));
        list.push(listed(
            source,
            "v1.3.0",
            false,
            &[
                "larp-v1.3.0-windows-FULL.zip",
                "larp-v1.3.0-windows-UPDATE.zip",
                "larp-v1.3.0-amd-windows-amd-FULL.zip",
                "larp-v1.3.0-amd-windows-amd-UPDATE.zip",
                "larp-v1.3.0-linux-linux-FULL.zip",
                "larp-v1.3.0-linux-linux-UPDATE.zip",
            ],
            false,
            "",
        ));
        format!("[{}]", list.join(","))
    }

    fn tags(info: &ReleaseInfo) -> Vec<&str> {
        info.history.iter().map(|n| n.tag.as_str()).collect()
    }

    /// No network: a checksum file must not be read.
    fn no_sums(_: Source, url: &str) -> Result<String, ReleaseError> {
        panic!("the checksum file {url} must not be read");
    }

    #[test]
    fn each_build_gets_its_own_release_from_the_real_list_of_2026_12_10() {
        let json = the_list_of_2026_12_10(Source::GitHub);
        // Standard: the stable release, or with the choice on the newest candidate.
        let off = pick_release(&json, Flavor::Standard, false).expect("a release");
        assert_eq!(off.tag, "v1.3.0");
        assert_eq!(off.asset_name, "larp-v1.3.0-windows-FULL.zip");
        assert!(!off.prerelease);
        assert_eq!(off.source, Source::GitHub);
        assert_eq!(off.sha256, name_hash("larp-v1.3.0-windows-FULL.zip"));
        assert_eq!(tags(&off), ["v1.3.0"]);
        let on = pick_release(&json, Flavor::Standard, true).expect("a release");
        assert_eq!(on.tag, "v1.3.1-rc.4");
        assert_eq!(on.asset_name, "larp-v1.3.1-rc.4-windows-FULL.zip");
        assert!(on.prerelease);
        assert_eq!(
            tags(&on),
            [
                "v1.3.1-rc.4",
                "v1.3.1-rc.3",
                "v1.3.1-rc.2",
                "v1.3.1-rc.1",
                "v1.3.0"
            ],
            "no Linux, AMD or Intel Arc tag, and not the test release"
        );
        // AMD: its package of the stable release, or the newest AMD candidate.
        let off = pick_release(&json, Flavor::Amd, false).expect("a release");
        assert_eq!(off.tag, "v1.3.0");
        assert_eq!(off.asset_name, "larp-v1.3.0-amd-windows-amd-FULL.zip");
        assert!(!off.prerelease);
        let on = pick_release(&json, Flavor::Amd, true).expect("a release");
        assert_eq!(on.tag, "v1.3.1-amd-rc.4");
        assert_eq!(on.asset_name, "larp-v1.3.1-amd-rc.4-windows-amd-FULL.zip");
        assert!(on.prerelease);
        // Intel Arc has no stable release: its newest candidate either way.
        for prereleases in [false, true] {
            let arc = pick_release(&json, Flavor::Arc, prereleases).expect("a release");
            assert_eq!(arc.tag, "v1.3.1-arc-rc.4", "{prereleases}");
            assert_eq!(
                arc.asset_name, "larp-v1.3.1-arc-rc.4-windows-arc-FULL.zip",
                "{prereleases}"
            );
            assert!(arc.prerelease);
            assert_eq!(arc.flavor, Flavor::Arc);
            assert_eq!(
                tags(&arc),
                [
                    "v1.3.1-arc-rc.4",
                    "v1.3.1-arc-rc.3",
                    "v1.3.1-arc-rc.2",
                    "v1.3.1-arc-rc.1",
                    "v1.3.0-arc-rc.1"
                ]
            );
        }
        // A Linux package, an UPDATE zip and the test release are never picked.
        for flavor in [Flavor::Standard, Flavor::Amd, Flavor::Arc] {
            for prereleases in [false, true] {
                let info = pick_release(&json, flavor, prereleases).expect("a release");
                assert!(!info.asset_name.contains("linux"), "{info:?}");
                assert!(!info.asset_name.contains("UPDATE"), "{info:?}");
                assert!(!tags(&info).contains(&"v1.3.1-rc.3-test1"), "{info:?}");
                assert!(
                    !tags(&info).iter().any(|tag| tag.contains("linux")),
                    "{info:?}"
                );
            }
        }
        // Only Linux packages: no release for any build.
        let linux_only = format!(
            "[{}]",
            listed(
                Source::GitHub,
                "v1.3.1-linux-rc.4",
                true,
                &["larp-v1.3.1-linux-rc.4-linux-FULL.zip"],
                false,
                ""
            )
        );
        for flavor in [Flavor::Standard, Flavor::Amd, Flavor::Arc] {
            assert_eq!(
                pick_release(&linux_only, flavor, true),
                Err(ReleaseError::NoRelease(flavor))
            );
        }
    }

    /// With the choice off a build with a stable release is offered only
    /// stable ones; one without (Intel Arc) is offered what it has.
    #[test]
    fn the_pre_release_rule_is_the_same_for_every_build() {
        let stable =
            |tag: &str, asset: &str| listed(Source::GitHub, tag, false, &[asset], false, "");
        let candidate =
            |tag: &str, asset: &str| listed(Source::GitHub, tag, true, &[asset], false, "");
        // A candidate listed before a lower stable release, for each build.
        let json = format!(
            "[{}]",
            [
                candidate("v1.4.0-rc.1", "larp-v1.4.0-rc.1-windows-FULL.zip"),
                stable("v1.3.0", "larp-v1.3.0-windows-FULL.zip"),
                candidate(
                    "v1.4.0-amd-rc.1",
                    "larp-v1.4.0-amd-rc.1-windows-amd-FULL.zip"
                ),
                stable("v1.3.0-amd", "larp-v1.3.0-amd-windows-amd-FULL.zip"),
                candidate(
                    "v1.4.0-arc-rc.1",
                    "larp-v1.4.0-arc-rc.1-windows-arc-FULL.zip"
                ),
            ]
            .join(",")
        );
        for (flavor, off, on) in [
            (Flavor::Standard, "v1.3.0", "v1.4.0-rc.1"),
            (Flavor::Amd, "v1.3.0-amd", "v1.4.0-amd-rc.1"),
            (Flavor::Arc, "v1.4.0-arc-rc.1", "v1.4.0-arc-rc.1"),
        ] {
            assert_eq!(
                pick_release(&json, flavor, false).expect("a release").tag,
                off,
                "{flavor:?} off"
            );
            assert_eq!(
                pick_release(&json, flavor, true).expect("a release").tag,
                on,
                "{flavor:?} on"
            );
        }
        // With the choice off the history is what was considered.
        let off = pick_release(&json, Flavor::Standard, false).expect("a release");
        assert_eq!(tags(&off), ["v1.3.0"]);
        // The first listed of equal versions wins.
        let equal = format!(
            "[{}]",
            [
                stable("v1.3.0-amd", "larp-v1.3.0-amd-windows-amd-FULL.zip"),
                stable("v1.3.0", "larp-v1.3.0-amd-windows-amd-FULL.zip"),
            ]
            .join(",")
        );
        assert_eq!(
            pick_release(&equal, Flavor::Amd, false)
                .expect("a release")
                .tag,
            "v1.3.0-amd"
        );
    }

    #[test]
    fn the_intel_arc_package_is_its_own_and_the_other_builds_never_match_it() {
        assert_eq!(Flavor::Arc.label(), "Intel Arc");
        assert!(Flavor::Arc.is_full_asset("larp-v1.3.1-arc-rc.4-windows-arc-FULL.zip"));
        assert!(Flavor::Arc.is_full_asset("LARP-V1.3.1-ARC-RC.4-WINDOWS-ARC-FULL.ZIP"));
        assert!(!Flavor::Arc.is_full_asset("larp-v1.3.1-arc-rc.4-windows-arc-UPDATE.zip"));
        assert!(!Flavor::Arc.is_full_asset("larp-v1.3.1-rc.4-windows-FULL.zip"));
        assert!(!Flavor::Arc.is_full_asset("larp-v1.3.1-amd-rc.4-windows-amd-FULL.zip"));
        assert!(!Flavor::Arc.is_full_asset("larp-v1.3.1-linux-rc.4-linux-FULL.zip"));
        for other in [
            "larp-v1.3.1-arc-rc.4-windows-arc-FULL.zip",
            "larp-v1.3.1-amd-rc.4-windows-amd-FULL.zip",
            "larp-v1.3.1-linux-rc.4-linux-FULL.zip",
            "larp-v1.3.0-linux-linux-FULL.zip",
            "larp-v1.3.1-rc.3-test1-windows-nvidia-UPDATE.zip",
        ] {
            assert!(!Flavor::Standard.is_full_asset(other), "{other}");
        }
        assert!(Flavor::Standard.is_full_asset("larp-v1.3.1-rc.4-windows-FULL.zip"));
        assert!(!Flavor::Amd.is_full_asset("larp-v1.3.1-arc-rc.4-windows-arc-FULL.zip"));
        // The marker of an Intel Arc install reads back.
        let home = tempfile::tempdir().expect("a temp dir");
        let marker = Installed {
            tag: "v1.3.1-arc-rc.4".into(),
            build: Flavor::Arc,
            asset: "larp-v1.3.1-arc-rc.4-windows-arc-FULL.zip".into(),
            sha256: "c".repeat(64),
            installed_at: 1_800_000_000,
        };
        write_marker(home.path(), &marker).expect("written");
        assert_eq!(read_installed(home.path()), Some(marker));
    }

    #[test]
    fn the_build_txt_lines_of_the_new_scheme_name_the_build() {
        for (line, tag, build) in [
            (
                "LarpCity v1.3.1-arc-rc.4 - Windows Intel Arc [Test] (FULL)",
                "v1.3.1-arc-rc.4",
                Flavor::Arc,
            ),
            (
                "LarpCity v1.3.1-amd-rc.4 - Windows AMD [Test] (FULL)",
                "v1.3.1-amd-rc.4",
                Flavor::Amd,
            ),
            (
                "LarpCity v1.3.1-rc.4 - Windows NVIDIA (release candidate) (FULL)",
                "v1.3.1-rc.4",
                Flavor::Standard,
            ),
            (
                "LarpCity v1.3.0-amd - Windows AMD (FULL)",
                "v1.3.0-amd",
                Flavor::Amd,
            ),
            (
                "LarpCity v1.3.0 - Windows NVIDIA (FULL)",
                "v1.3.0",
                Flavor::Standard,
            ),
        ] {
            assert_eq!(
                parse_build_txt(line),
                Some((tag.to_string(), build)),
                "{line}"
            );
        }
        // The word `arc` counts in the tag in any case, or as `Arc` in the line.
        assert_eq!(
            parse_build_txt("LarpCity v1.3.1-ARC-rc.1 - Windows (FULL)").map(|(_, b)| b),
            Some(Flavor::Arc)
        );
        assert_eq!(
            parse_build_txt("LarpCity v1.3.1 - Windows Intel Arc (FULL)").map(|(_, b)| b),
            Some(Flavor::Arc)
        );
        // Only the whole word: no false positive from a word that has it inside.
        for line in [
            "LarpCity v1.3.1-search-rc.1 - Windows NVIDIA (FULL)",
            "LarpCity v1.3.1 - Windows NVIDIA (FULL) archive",
            "LarpCity v1.3.1 - Windows Arcade (FULL)",
            "LarpCity v1.3.1-arcade-rc.1 - Windows (FULL)",
            "LarpCity v1.3.1 - Windows (research build)",
        ] {
            assert_eq!(
                parse_build_txt(line).map(|(_, b)| b),
                Some(Flavor::Standard),
                "{line}"
            );
        }
        // AMD is checked first.
        assert_eq!(
            parse_build_txt("LarpCity v1.3.1-amd-rc.4 - Windows AMD, not Intel Arc")
                .map(|(_, b)| b),
            Some(Flavor::Amd)
        );
    }

    #[test]
    fn a_tag_with_a_pre_release_marker_is_a_pre_release_tag() {
        for tag in [
            "v1.3.1-rc.4",
            "v1.3.1-amd-rc.4",
            "v1.3.1-arc-rc.1",
            "v1.2.6-rc2",
            "v1.2.6-beta.1",
            "v1.2.6-alpha",
            "v1.2.6-pre.3",
        ] {
            assert!(is_pre_release_tag(tag), "{tag}");
        }
        for tag in ["v1.3.0", "v1.3.0-amd", "v1.1.12-amd.2", "v1.2.6-rcx", "v2"] {
            assert!(!is_pre_release_tag(tag), "{tag}");
        }
    }

    // -- merging the two sources -----------------------------------------------------------

    /// The SHA256SUMS.txt of a release, as the server writes it: CRLF lines,
    /// upper-case hashes.
    fn sums_text(assets: &[&str]) -> String {
        assets
            .iter()
            .map(|name| format!("{}  {name}\r\n", name_hash(name).to_uppercase()))
            .collect()
    }

    #[test]
    fn a_release_only_git_larpcity_xyz_has_beats_an_older_one_of_github() {
        let std = |round: &str| format!("larp-v1.3.1-rc.{round}-windows-FULL.zip");
        let github = format!(
            "[{}]",
            [
                listed(Source::GitHub, "v1.3.1-rc.3", true, &[&std("3")], true, ""),
                listed(
                    Source::GitHub,
                    "v1.3.0",
                    false,
                    &["larp-v1.3.0-windows-FULL.zip"],
                    false,
                    ""
                ),
            ]
            .join(",")
        );
        let larpcity = format!(
            "[{}]",
            [
                listed(
                    Source::LarpCity,
                    "v1.3.1-rc.4",
                    true,
                    &[&std("4")],
                    true,
                    ""
                ),
                listed(
                    Source::LarpCity,
                    "v1.3.1-rc.3",
                    true,
                    &[&std("3")],
                    true,
                    ""
                ),
                listed(
                    Source::LarpCity,
                    "v1.3.0",
                    false,
                    &["larp-v1.3.0-windows-FULL.zip"],
                    false,
                    ""
                ),
            ]
            .join(",")
        );
        let picked =
            pick_merged(Some(&github), Some(&larpcity), Flavor::Standard, true).expect("a release");
        assert_eq!(picked.info.tag, "v1.3.1-rc.4");
        assert_eq!(picked.info.source, Source::LarpCity);
        assert_eq!(
            picked.info.url,
            "https://git.larpcity.xyz/larpcity/larp/releases/download/v1.3.1-rc.4/larp-v1.3.1-rc.4-windows-FULL.zip"
        );
        assert_eq!(picked.info.sha256, "", "not settled before complete");
        // Its checksum comes from its own SHA256SUMS.txt (CRLF, upper case),
        // read from the server it is on.
        let info = picked
            .complete(&|source, url| {
                assert_eq!(source, Source::LarpCity);
                assert_eq!(
                    url,
                    "https://git.larpcity.xyz/larpcity/larp/releases/download/v1.3.1-rc.4/SHA256SUMS.txt"
                );
                Ok(sums_text(&[
                    "larp-v1.3.1-rc.4-windows-amd-FULL.zip",
                    "larp-v1.3.1-rc.4-windows-FULL.zip",
                ]))
            })
            .expect("settled");
        assert_eq!(info.sha256, name_hash("larp-v1.3.1-rc.4-windows-FULL.zip"));
        assert_eq!(info.sha256, info.sha256.to_lowercase());
        // A tag that is in both lists is in the history once; newest first.
        assert_eq!(tags(&info), ["v1.3.1-rc.4", "v1.3.1-rc.3", "v1.3.0"]);
        // With the choice off the stable release stays the offer (the entry
        // of GitHub, which has it: its digest, its address).
        let off = pick_merged(Some(&github), Some(&larpcity), Flavor::Standard, false)
            .expect("a release")
            .complete(&no_sums)
            .expect("settled");
        assert_eq!(off.tag, "v1.3.0");
        assert_eq!(off.source, Source::GitHub);
    }

    #[test]
    fn a_tag_in_both_lists_is_the_github_entry_with_its_digest() {
        let asset = "larp-v1.3.1-rc.4-windows-FULL.zip";
        let github = format!(
            "[{}]",
            listed(Source::GitHub, "v1.3.1-rc.4", true, &[asset], false, "")
        );
        let larpcity = format!(
            "[{}]",
            listed(Source::LarpCity, "v1.3.1-rc.4", true, &[asset], true, "")
        );
        let info = pick_merged(Some(&github), Some(&larpcity), Flavor::Standard, true)
            .expect("a release")
            .complete(&no_sums)
            .expect("settled without reading anything");
        assert_eq!(info.source, Source::GitHub);
        assert_eq!(info.sha256, name_hash(asset));
        assert!(info.url.starts_with("https://github.com/"), "{}", info.url);
        assert_eq!(tags(&info), ["v1.3.1-rc.4"]);
    }

    #[test]
    fn one_source_alone_is_enough() {
        let asset = "larp-v1.3.1-arc-rc.4-windows-arc-FULL.zip";
        let github = format!(
            "[{}]",
            listed(Source::GitHub, "v1.3.1-arc-rc.4", true, &[asset], false, "")
        );
        let larpcity = format!(
            "[{}]",
            listed(
                Source::LarpCity,
                "v1.3.1-arc-rc.4",
                true,
                &[asset],
                true,
                ""
            )
        );
        // GitHub absent (its fetch failed): git.larpcity.xyz's release, its
        // checksum from its file.
        let info = pick_merged(None, Some(&larpcity), Flavor::Arc, false)
            .expect("a release")
            .complete(&|_, _| Ok(sums_text(&[asset])))
            .expect("settled");
        assert_eq!(
            (info.tag.as_str(), info.source),
            ("v1.3.1-arc-rc.4", Source::LarpCity)
        );
        assert_eq!(info.sha256, name_hash(asset));
        // git.larpcity.xyz absent: GitHub's, its digest.
        let info = pick_merged(Some(&github), None, Flavor::Arc, false)
            .expect("a release")
            .complete(&no_sums)
            .expect("settled");
        assert_eq!(
            (info.tag.as_str(), info.source),
            ("v1.3.1-arc-rc.4", Source::GitHub)
        );
        assert_eq!(info.sha256, name_hash(asset));
        // Neither: nothing to pick from.
        assert_eq!(
            pick_merged(None, None, Flavor::Arc, false),
            Err(ReleaseError::NoRelease(Flavor::Arc))
        );
        // A list that is no JSON counts as absent while the other is fine.
        let info = pick_merged(Some("not json"), Some(&larpcity), Flavor::Arc, false)
            .expect("a release")
            .complete(&|_, _| Ok(sums_text(&[asset])))
            .expect("settled");
        assert_eq!(info.source, Source::LarpCity);
        let info = pick_merged(Some(&github), Some("not json"), Flavor::Arc, false)
            .expect("a release")
            .complete(&no_sums)
            .expect("settled");
        assert_eq!(info.source, Source::GitHub);
    }

    #[test]
    fn a_github_copy_without_the_builds_full_package_gives_way_to_the_other_source() {
        let github = format!(
            "[{}]",
            listed(
                Source::GitHub,
                "v1.3.1-rc.4",
                true,
                &["larp-v1.3.1-rc.4-windows-nvidia-UPDATE.zip"],
                false,
                ""
            )
        );
        let asset = "larp-v1.3.1-rc.4-windows-FULL.zip";
        let larpcity = format!(
            "[{}]",
            listed(Source::LarpCity, "v1.3.1-rc.4", true, &[asset], true, "")
        );
        let info = pick_merged(Some(&github), Some(&larpcity), Flavor::Standard, true)
            .expect("a release")
            .complete(&|_, _| Ok(sums_text(&[asset])))
            .expect("settled");
        assert_eq!(info.tag, "v1.3.1-rc.4");
        assert_eq!(info.source, Source::LarpCity);
        assert_eq!(info.asset_name, asset);
        // A draft copy gives way too.
        let draft = github
            .replace(r#""draft":false"#, r#""draft":true"#)
            .replace("windows-nvidia-UPDATE", "windows-FULL");
        let info = pick_merged(Some(&draft), Some(&larpcity), Flavor::Standard, true)
            .expect("a release")
            .complete(&|_, _| Ok(sums_text(&[asset])))
            .expect("settled");
        assert_eq!(info.source, Source::LarpCity);
    }

    /// Whether the build has a stable release is told from both lists
    /// together: one that is only on git.larpcity.xyz counts.
    #[test]
    fn a_stable_release_only_one_source_has_still_wins_with_the_choice_off() {
        let rc = "larp-v1.3.1-rc.4-windows-FULL.zip";
        let github = format!(
            "[{}]",
            listed(Source::GitHub, "v1.3.1-rc.4", true, &[rc], false, "")
        );
        let notes = format!(
            "larp-v1.3.0-windows-FULL.zip   {}\n",
            name_hash("larp-v1.3.0-windows-FULL.zip").to_uppercase()
        );
        let larpcity = format!(
            "[{}]",
            listed(
                Source::LarpCity,
                "v1.3.0",
                false,
                &["larp-v1.3.0-windows-FULL.zip"],
                false,
                &notes
            )
        );
        let off = pick_merged(Some(&github), Some(&larpcity), Flavor::Standard, false)
            .expect("a release")
            .complete(&no_sums)
            .expect("settled from the notes");
        assert_eq!((off.tag.as_str(), off.source), ("v1.3.0", Source::LarpCity));
        assert_eq!(off.sha256, name_hash("larp-v1.3.0-windows-FULL.zip"));
        let on =
            pick_merged(Some(&github), Some(&larpcity), Flavor::Standard, true).expect("a release");
        assert_eq!(on.info.tag, "v1.3.1-rc.4");
        assert_eq!(on.info.source, Source::GitHub);
    }

    #[test]
    fn both_lists_failing_is_githubs_error_and_git_larpcity_xyz_never_says_github() {
        // Both unreadable: GitHub's error.
        match pick_merged(Some("nope"), Some("nope"), Flavor::Amd, false) {
            Err(error @ ReleaseError::Parse(_)) => {
                assert!(error.to_string().contains("GitHub"), "{error}")
            }
            other => panic!("{other:?}"),
        }
        // git.larpcity.xyz's list alone unreadable: an error that names it.
        let alone = pick_merged(None, Some("nope"), Flavor::Amd, false).expect_err("refused");
        assert!(matches!(
            alone,
            ReleaseError::Remote {
                source: Source::LarpCity,
                ..
            }
        ));
        assert!(alone.to_string().contains("git.larpcity.xyz"), "{alone}");
        assert!(!alone.to_string().contains("GitHub"), "{alone}");
        // Every failure told for git.larpcity.xyz names it and not GitHub; the
        // GitHub ones are not touched.
        for error in [
            ReleaseError::Network("dns error".into()),
            ReleaseError::RateLimited("try again in a while".into()),
            ReleaseError::Http(502),
            ReleaseError::Parse("expected value".into()),
        ] {
            let told = told_for(Source::LarpCity, error.clone());
            let text = told.to_string();
            assert!(matches!(told, ReleaseError::Remote { .. }), "{text}");
            assert!(text.contains("git.larpcity.xyz"), "{text}");
            assert!(!text.contains("GitHub"), "{text}");
            assert_eq!(told_for(Source::GitHub, error.clone()), error);
        }
        assert_eq!(
            told_for(Source::LarpCity, ReleaseError::Cancelled),
            ReleaseError::Cancelled
        );
        assert_eq!(
            told_for(Source::LarpCity, ReleaseError::Http(404)).to_string(),
            "git.larpcity.xyz answered with HTTP 404"
        );
        // The refusal text does not claim a source.
        let refused = ReleaseError::NoDigest("larp-x.zip".into()).to_string();
        assert!(!refused.contains("GitHub"), "{refused}");
        assert!(refused.contains("cannot be verified"), "{refused}");
    }

    #[test]
    fn the_fetches_of_both_sources_make_one_check() {
        let down = |source: Source| told_for(source, ReleaseError::Network("offline".into()));
        // Both fail: GitHub's error.
        assert_eq!(
            listings_of(Err(down(Source::GitHub)), Err(down(Source::LarpCity))),
            Err(down(Source::GitHub))
        );
        // One fails: left out, and told in the log lines.
        let listings =
            listings_of(Ok("[]".into()), Err(down(Source::LarpCity))).expect("one is enough");
        assert_eq!(listings.github.as_deref(), Some("[]"));
        assert_eq!(listings.larpcity, None);
        assert_eq!(listings.problems.len(), 1);
        assert!(
            listings.problems[0].starts_with("git.larpcity.xyz: "),
            "{listings:?}"
        );
        assert!(!listings.problems[0].contains("GitHub"), "{listings:?}");
        let listings =
            listings_of(Err(down(Source::GitHub)), Ok("[]".into())).expect("one is enough");
        assert_eq!(listings.github, None);
        assert_eq!(listings.larpcity.as_deref(), Some("[]"));
        assert!(listings.problems[0].starts_with("GitHub: "), "{listings:?}");
        // Both fine: no problems.
        let both = listings_of(Ok("[1]".into()), Ok("[2]".into())).expect("both");
        assert!(both.problems.is_empty());
        assert_eq!(
            Listings::github_only("[3]"),
            Listings {
                github: Some("[3]".into()),
                ..Listings::default()
            }
        );
    }

    #[test]
    fn git_larpcity_xyz_is_read_page_by_page_up_to_three_pages() {
        let page = |count: usize| {
            format!(
                "[{}]",
                (0..count)
                    .map(|n| format!(r#"{{"tag_name":"v{n}"}}"#))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        };
        let count_of = |text: &str| {
            serde_json::from_str::<Vec<serde_json::Value>>(text)
                .expect("a list")
                .len()
        };
        // A short first page is the only one.
        let mut asked = Vec::new();
        let joined = join_pages(Source::LarpCity, &mut |n| {
            asked.push(n);
            Ok(page(12))
        })
        .expect("joined");
        assert_eq!((asked, count_of(&joined)), (vec![1], 12));
        // Full pages go on until a short one.
        let mut asked = Vec::new();
        let joined = join_pages(Source::LarpCity, &mut |n| {
            asked.push(n);
            Ok(page(if n < 3 { 50 } else { 14 }))
        })
        .expect("joined");
        assert_eq!((asked, count_of(&joined)), (vec![1, 2, 3], 114));
        let mut asked = Vec::new();
        let joined = join_pages(Source::LarpCity, &mut |n| {
            asked.push(n);
            Ok(page(if n < 2 { 50 } else { 3 }))
        })
        .expect("joined");
        assert_eq!((asked, count_of(&joined)), (vec![1, 2], 53));
        // Never more than three pages, even when every one is full.
        let mut asked = Vec::new();
        let joined = join_pages(Source::LarpCity, &mut |n| {
            asked.push(n);
            Ok(page(50))
        })
        .expect("joined");
        assert_eq!((asked, count_of(&joined)), (vec![1, 2, 3], 150));
        // A page that fails, or is no list, fails it all, told for the server.
        let failed = join_pages(Source::LarpCity, &mut |n| {
            if n == 2 {
                Err(ReleaseError::Http(500))
            } else {
                Ok(page(50))
            }
        });
        assert_eq!(failed, Err(ReleaseError::Http(500)));
        let not_a_list = join_pages(Source::LarpCity, &mut |_| Ok("{}".to_string()))
            .expect_err("refused");
        assert!(
            matches!(not_a_list, ReleaseError::Remote { .. }),
            "{not_a_list:?}"
        );
        assert!(!not_a_list.to_string().contains("GitHub"), "{not_a_list}");
        assert!(LARPCITY_RELEASES_URL.starts_with("https://git.larpcity.xyz/api/v1/"));
        assert!(LARPCITY_RELEASES_URL.ends_with("?limit=50"));
        assert!(GTAHUB_RELEASES_URL.starts_with("https://git.gtahub.st/api/v1/"));
        assert!(GTAHUB_RELEASES_URL.ends_with("?limit=50"));
        assert!(GITHUB_RELEASES_URL.ends_with("?per_page=100"));
        assert_eq!(Source::LarpCity.label(), "git.larpcity.xyz");
        assert_eq!(Source::GtaHub.label(), "git.gtahub.st");
        assert_eq!(Source::GitHub.label(), "GitHub");
    }

    // -- checksums ---------------------------------------------------------------------

    #[test]
    fn a_checksum_is_read_from_a_sums_file_or_from_a_line_of_the_notes() {
        let asset = "larp-v1.3.1-amd-rc.4-windows-amd-FULL.zip";
        let hash = "5453B8E75DF84B4E25277DEA33FD084BF4BB545E7C658F2EDBDEF4AE75C962CF";
        let lower = hash.to_lowercase();
        // The sums file: CRLF, upper-case hash first.
        let sums = format!(
            "{hash}  {asset}\r\n{}  larp-v1.3.1-amd-rc.4-windows-amd-UPDATE.zip\r\n",
            "A".repeat(64)
        );
        assert_eq!(find_checksum(&sums, asset), Checksum::Found(lower.clone()));
        // The notes: the name first, then the hash.
        let notes = format!(
            "Packages\n\n{asset}         {hash}\nlarp-v1.3.0-windows-FULL.zip   {}\n",
            "B".repeat(64)
        );
        assert_eq!(find_checksum(&notes, asset), Checksum::Found(lower.clone()));
        // Any case in the name, marks around it.
        assert_eq!(
            find_checksum(&format!("| `{}` | {hash} |", asset.to_uppercase()), asset),
            Checksum::Found(lower.clone())
        );
        assert_eq!(
            find_checksum(&format!("{hash} *{asset}"), asset),
            Checksum::Found(lower.clone())
        );
        // The same hash twice is no disagreement.
        assert_eq!(
            find_checksum(&format!("{hash}  {asset}\n{lower}  {asset}\n"), asset),
            Checksum::Found(lower.clone())
        );
        // Two different hashes for the file: a conflict.
        assert_eq!(
            find_checksum(
                &format!("{hash}  {asset}\n{}  {asset}\n", "C".repeat(64)),
                asset
            ),
            Checksum::Conflict
        );
        // Nothing: no line with the name, no hash on it, two hashes on it, a
        // longer or shorter hex run, or the name inside a longer file name.
        for text in [
            String::new(),
            format!("{hash}  larp-v1.3.1-amd-rc.4-windows-amd-UPDATE.zip"),
            format!("{asset} is the package"),
            format!("{asset}  {hash}  {}", "D".repeat(64)),
            format!("{asset}  {hash}0"),
            format!("{asset}  {}", &hash[..63]),
            format!("{hash}  {asset}.sig"),
            format!("{hash}  my-{asset}"),
            format!("{hash}\n{asset}"),
        ] {
            assert_eq!(find_checksum(&text, asset), Checksum::Nothing, "{text}");
        }
        // The standard build's file is not found in the AMD build's line.
        assert_eq!(
            find_checksum(
                &format!("{hash}  larp-v1.3.0-amd-windows-amd-FULL.zip"),
                "larp-v1.3.0-windows-FULL.zip"
            ),
            Checksum::Nothing
        );
        // A sentence ending in the name still counts.
        assert_eq!(
            find_checksum(&format!("The package is {asset}. SHA-256: {hash}"), asset),
            Checksum::Found(lower)
        );
    }

    #[test]
    fn a_release_with_no_digest_is_settled_by_its_sums_file_then_its_notes() {
        let asset = "larp-v1.3.1-amd-rc.4-windows-amd-FULL.zip";
        let hash = name_hash(asset);
        let from = |body: &str, sums: bool| {
            let json = format!(
                "[{}]",
                listed(
                    Source::LarpCity,
                    "v1.3.1-amd-rc.4",
                    true,
                    &[asset],
                    sums,
                    body
                )
            );
            pick_merged(None, Some(&json), Flavor::Amd, true).expect("a release")
        };
        // The sums file wins over the notes.
        let notes = format!("{asset}  {}\n", "e".repeat(64));
        let info = from(&notes, true)
            .complete(&|_, _| Ok(sums_text(&[asset])))
            .expect("settled");
        assert_eq!(info.sha256, hash);
        // A sums file that does not name the asset: the notes.
        let notes = format!("{asset}  {}\n", hash.to_uppercase());
        let info = from(&notes, true)
            .complete(&|_, _| Ok(sums_text(&["larp-other.zip"])))
            .expect("settled");
        assert_eq!(info.sha256, hash);
        // A sums file that cannot be read: the notes too.
        let info = from(&notes, true)
            .complete(&|_, _| Err(ReleaseError::Http(500)))
            .expect("settled");
        assert_eq!(info.sha256, hash);
        // No file: the notes alone, and the network is not touched.
        let info = from(&notes, false).complete(&no_sums).expect("settled");
        assert_eq!(info.sha256, hash);
        // Two disagreeing lines, in the file or in the notes: refused.
        let conflict = format!("{}  {asset}\n{}  {asset}\n", "1".repeat(64), "2".repeat(64));
        assert_eq!(
            from("", true).complete(&|_, _| Ok(conflict.clone())),
            Err(ReleaseError::NoDigest(asset.into()))
        );
        assert_eq!(
            from(&conflict, false).complete(&no_sums),
            Err(ReleaseError::NoDigest(asset.into()))
        );
        // A conflicting file is refused even when the notes have a hash.
        assert_eq!(
            from(&notes, true).complete(&|_, _| Ok(conflict.clone())),
            Err(ReleaseError::NoDigest(asset.into()))
        );
        // No hash anywhere: refused.
        assert_eq!(
            from("Nothing about hashes here.", false).complete(&no_sums),
            Err(ReleaseError::NoDigest(asset.into()))
        );
        assert_eq!(
            from("", true).complete(&|_, _| Ok(String::new())),
            Err(ReleaseError::NoDigest(asset.into()))
        );
        // A file that cannot be read and no notes line: the read failure is told.
        assert_eq!(
            from("", true).complete(&|_, _| Err(ReleaseError::Http(500))),
            Err(ReleaseError::Http(500))
        );
        // The release's checksum file is found by either name, in any case.
        for name in [
            "SHA256SUMS.txt",
            "sha256sums.TXT",
            "sha256.txt",
            "SHA256.TXT",
        ] {
            assert!(is_sums_file(name), "{name}");
        }
        assert!(!is_sums_file("sha256sums.txt.sig"));
        assert!(!is_sums_file("README.txt"));
    }

    /// A GitHub digest is used as it is; the sums file is not read for it.
    #[test]
    fn a_digest_settles_a_release_without_reading_anything() {
        let asset = "larp-v1.3.0-amd-windows-amd-FULL.zip";
        let json = format!(
            "[{}]",
            listed(Source::GitHub, "v1.3.0", false, &[asset], true, "")
        );
        let info = pick_release(&json, Flavor::Amd, false).expect("a release");
        assert_eq!(info.sha256, name_hash(asset));
        let info = pick_merged(Some(&json), None, Flavor::Amd, false)
            .expect("a release")
            .complete(&no_sums)
            .expect("settled");
        assert_eq!(info.sha256, name_hash(asset));
    }

    /// Without the network `pick_release` takes the notes' line too.
    #[test]
    fn pick_release_reads_a_notes_line_but_never_the_network() {
        let asset = "larp-v1.3.0-windows-FULL.zip";
        let notes = format!("{asset}   {}\n", name_hash(asset).to_uppercase());
        let json = format!(
            "[{}]",
            listed(Source::LarpCity, "v1.3.0", false, &[asset], false, &notes)
        );
        assert_eq!(
            pick_release(&json, Flavor::Standard, false)
                .expect("a release")
                .sha256,
            name_hash(asset)
        );
        // A sums file there is not read: no line in the notes, no digest.
        let json = format!(
            "[{}]",
            listed(Source::LarpCity, "v1.3.0", false, &[asset], true, "")
        );
        assert_eq!(
            pick_release(&json, Flavor::Standard, false),
            Err(ReleaseError::NoDigest(asset.into()))
        );
    }

    // -- a setup from the second source --------------------------------------------------

    #[test]
    fn a_setup_from_git_larpcity_xyz_alone_is_checked_and_says_whose_hash_it_trusted() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let home = dir.path().join("home");
        let downloads = dir.path().join("downloads");
        let asset = "larp-v1.3.1-arc-rc.4-windows-arc-FULL.zip";
        // The package is already downloaded (so the network is not touched).
        let zip = full_package(dir.path(), "v1.3.1-arc-rc.4", &[]);
        let digest = sha256_file(&zip).expect("hash");
        std::fs::create_dir_all(&downloads).expect("downloads");
        std::fs::copy(&zip, downloads.join(asset)).expect("copy");
        let notes = format!("Packages\n\n{asset}   {}\n", digest.to_uppercase());
        let larpcity = format!(
            "[{}]",
            listed(
                Source::LarpCity,
                "v1.3.1-arc-rc.4",
                true,
                &[asset],
                false,
                &notes
            )
        );
        let listings = Listings {
            larpcity: Some(larpcity),
            gtahub: None,
            github: None,
            problems: vec!["GitHub: could not reach GitHub: offline".to_string()],
        };
        let request = SetupRequest {
            home: home.clone(),
            flavor: Flavor::Arc,
            prereleases: false,
            downloads,
        };
        let mut log = Vec::new();
        let outcome = run_setup(
            &request,
            Some(listings.clone()),
            &Vec::new,
            &Progress::default(),
            &mut |line| log.push(line.to_string()),
        )
        .expect("installed");
        assert!(
            matches!(&outcome, Outcome::Installed { tag, .. } if tag == "v1.3.1-arc-rc.4"),
            "{outcome:?}"
        );
        assert!(
            log.iter()
                .any(|l| l == "verified: the SHA-256 is the one git.larpcity.xyz lists"),
            "{log:?}"
        );
        assert!(
            log.iter()
                .any(|l| l.contains("GitHub: could not reach GitHub: offline")),
            "{log:?}"
        );
        let marker = read_installed(&home).expect("a marker");
        assert_eq!(
            (marker.tag.as_str(), marker.build),
            ("v1.3.1-arc-rc.4", Flavor::Arc)
        );
        assert_eq!(marker.sha256, digest);
        // Again: up to date.
        let again = run_setup(
            &request,
            Some(listings),
            &Vec::new,
            &Progress::default(),
            &mut |_| {},
        )
        .expect("checked");
        assert_eq!(
            again,
            Outcome::UpToDate {
                tag: "v1.3.1-arc-rc.4".into()
            }
        );
    }

    #[test]
    fn listings_with_fallback_prefers_larpcity_then_gtahub_then_github() {
        let down = |source: Source| told_for(source, ReleaseError::Network("offline".into()));
        let panic_fn = || -> Result<String, ReleaseError> { panic!("should not be called") };

        // Primary OK skips fallbacks entirely.
        let primary =
            listings_with_fallback(&|| Ok("[]".into()), &panic_fn, &panic_fn).expect("larpcity");
        assert_eq!(primary.larpcity.as_deref(), Some("[]"));
        assert_eq!(primary.gtahub, None);
        assert_eq!(primary.github, None);
        assert!(primary.problems.is_empty());

        // Primary down -> GTA HUB (and GitHub is skipped).
        let second =
            listings_with_fallback(&|| Err(down(Source::LarpCity)), &|| Ok("[]".into()), &panic_fn)
                .expect("gtahub");
        assert_eq!(second.larpcity, None);
        assert_eq!(second.gtahub.as_deref(), Some("[]"));
        assert_eq!(second.github, None);
        assert_eq!(second.problems.len(), 1);
        assert!(second.problems[0].starts_with("git.larpcity.xyz: "));

        // Primary + GTA HUB down -> GitHub.
        let third = listings_with_fallback(
            &|| Err(down(Source::LarpCity)),
            &|| Err(down(Source::GtaHub)),
            &|| Ok("[]".into()),
        )
        .expect("github");
        assert_eq!(third.github.as_deref(), Some("[]"));
        assert_eq!(third.problems.len(), 2);
        assert!(third.problems[0].starts_with("git.larpcity.xyz: "));
        assert!(third.problems[1].starts_with("git.gtahub.st: "));

        // All three down -> returns primary (larpcity) error.
        let all_down = listings_with_fallback(
            &|| Err(down(Source::LarpCity)),
            &|| Err(down(Source::GtaHub)),
            &|| Err(down(Source::GitHub)),
        );
        assert_eq!(all_down, Err(down(Source::LarpCity)));
    }

    #[test]
    fn pick_merged_all_supports_gtahub_and_precedence() {
        let asset = "larp-v1.3.2-windows-FULL.zip";
        let gh = format!(
            "[{}]",
            listed(Source::GitHub, "v1.3.2", false, &[asset], false, "")
        );
        let lc = format!(
            "[{}]",
            listed(Source::LarpCity, "v1.3.2", false, &[asset], true, "")
        );
        let hub = format!(
            "[{}]",
            listed(Source::GtaHub, "v1.3.2", false, &[asset], true, "")
        );

        let only_hub = pick_merged_all(None, None, Some(&hub), Flavor::Standard, false)
            .expect("gtahub")
            .complete(&|source, _| {
                assert_eq!(source, Source::GtaHub);
                Ok(sums_text(&[asset]))
            })
            .expect("settled");
        assert_eq!(only_hub.source, Source::GtaHub);
        assert_eq!(only_hub.sha256, name_hash(asset));

        let lc_beats_hub = pick_merged_all(None, Some(&lc), Some(&hub), Flavor::Standard, false)
            .expect("lc")
            .complete(&|_, _| Ok(sums_text(&[asset])))
            .expect("settled");
        assert_eq!(lc_beats_hub.source, Source::LarpCity);

        let gh_beats_all =
            pick_merged_all(Some(&gh), Some(&lc), Some(&hub), Flavor::Standard, false)
                .expect("gh")
                .complete(&no_sums)
                .expect("settled");
        assert_eq!(gh_beats_all.source, Source::GitHub);
    }

    #[test]
    fn check_latest_with_falls_back_when_larpcity_sums_fetch_fails() {
        let asset = "larp-v1.3.2-windows-FULL.zip";
        let lc = format!(
            "[{}]",
            listed(Source::LarpCity, "v1.3.2", false, &[asset], true, "")
        );
        let hub = format!(
            "[{}]",
            listed(Source::GtaHub, "v1.3.2", false, &[asset], true, "")
        );
        let info = check_latest_with(
            Flavor::Standard,
            false,
            &|source| match source {
                Source::LarpCity => Ok(lc.clone()),
                Source::GtaHub => Ok(hub.clone()),
                Source::GitHub => panic!("should not query GitHub"),
            },
            &|source, _| match source {
                Source::LarpCity => Err(told_for(source, ReleaseError::Http(503))),
                Source::GtaHub => Ok(sums_text(&[asset])),
                Source::GitHub => panic!("should not query GitHub"),
            },
        )
        .expect("gtahub fallback");
        assert_eq!(info.source, Source::GtaHub);
        assert_eq!(info.sha256, name_hash(asset));
    }

    // -- the live servers ------------------------------------------------------------------

    /// Every build's check against the live servers (read only; nothing is
    /// written): the check for the standard, AMD and Intel Arc builds with the
    /// release-candidate choice off and on, then the same picks from
    /// git.larpcity.xyz alone and git.gtahub.st alone (asserting matching
    /// SHA-256 checksums for the same tag and asset), and comparing against
    /// GitHub when it is reachable. Run with `--ignored --nocapture`.
    #[test]
    #[ignore = "asks git.larpcity.xyz, git.gtahub.st, and GitHub for larp's releases (read only)"]
    fn the_real_merged_check_and_the_larpcity_listing_alone() {
        let builds = [Flavor::Standard, Flavor::Amd, Flavor::Arc];
        for flavor in builds {
            for prereleases in [false, true] {
                let latest = check_latest(flavor, prereleases).expect("the latest release");
                println!(
                    "CHECK {flavor:?} prereleases={prereleases}: tag={} source={} asset={} sha256={}",
                    latest.tag,
                    latest.source.label(),
                    latest.asset_name,
                    latest.sha256
                );
                assert_eq!(latest.flavor, flavor);
                assert_eq!(latest.sha256.len(), 64);
            }
        }
        let larpcity_json = fetch_larpcity_json().expect("git.larpcity.xyz's list");
        let larpcity: Vec<RawRelease> =
            serde_json::from_str(&larpcity_json).expect("git.larpcity.xyz's list parses");
        let gtahub_json = fetch_gtahub_json().expect("git.gtahub.st's list");
        let gtahub: Vec<RawRelease> =
            serde_json::from_str(&gtahub_json).expect("git.gtahub.st's list parses");
        let github: Option<Vec<RawRelease>> = match fetch_github_json() {
            Ok(json) => Some(serde_json::from_str(&json).expect("GitHub's list parses")),
            Err(error) => {
                println!("GITHUB unavailable (skipping GitHub comparison): {error}");
                None
            }
        };
        println!(
            "LISTS git.larpcity.xyz={} releases, git.gtahub.st={} releases, github={}",
            larpcity.len(),
            gtahub.len(),
            github
                .as_ref()
                .map_or_else(|| "unavailable".to_string(), |list| list.len().to_string())
        );
        let mut compared_gtahub = 0;
        let mut compared_github = 0;
        for flavor in builds {
            for prereleases in [false, true] {
                let lc = pick_merged_all(None, Some(&larpcity_json), None, flavor, prereleases)
                    .expect("a larpcity release")
                    .complete(&fetch_checksum_file)
                    .expect("a larpcity checksum");
                println!(
                    "LARPCITY ALONE {flavor:?} prereleases={prereleases}: tag={} source={} asset={} sha256={}",
                    lc.tag,
                    lc.source.label(),
                    lc.asset_name,
                    lc.sha256
                );
                assert_eq!(lc.source, Source::LarpCity);
                assert!(lc.url.starts_with("https://git.larpcity.xyz/"), "{}", lc.url);

                let hub = pick_merged_all(None, None, Some(&gtahub_json), flavor, prereleases)
                    .expect("a gtahub release")
                    .complete(&fetch_checksum_file)
                    .expect("a gtahub checksum");
                println!(
                    "GTAHUB ALONE {flavor:?} prereleases={prereleases}: tag={} source={} asset={} sha256={}",
                    hub.tag,
                    hub.source.label(),
                    hub.asset_name,
                    hub.sha256
                );
                assert_eq!(hub.source, Source::GtaHub);
                assert!(hub.url.starts_with("https://git.gtahub.st/"), "{}", hub.url);

                if lc.tag == hub.tag && lc.asset_name == hub.asset_name {
                    assert_eq!(
                        lc.sha256, hub.sha256,
                        "{} {}: git.larpcity.xyz and git.gtahub.st checksums differ",
                        lc.tag, lc.asset_name
                    );
                    compared_gtahub += 1;
                    println!("  git.larpcity.xyz and git.gtahub.st checksums match");
                } else {
                    println!(
                        "  tags/assets differ (larpcity={} {}, gtahub={} {})",
                        lc.tag, lc.asset_name, hub.tag, hub.asset_name
                    );
                }

                if let Some(github) = &github {
                    let theirs = github
                        .iter()
                        .find(|release| release.tag_name == lc.tag)
                        .and_then(|release| {
                            release
                                .assets
                                .iter()
                                .find(|asset| asset.name == lc.asset_name)
                        })
                        .and_then(|asset| asset.digest.as_deref())
                        .and_then(parse_digest);
                    match theirs {
                        Some(digest) => {
                            assert_eq!(
                                lc.sha256, digest,
                                "{} {}: the checksum of git.larpcity.xyz is not GitHub's digest",
                                lc.tag, lc.asset_name
                            );
                            compared_github += 1;
                            println!("  equals GitHub's digest for the same tag and asset");
                        }
                        None => println!("  GitHub has no digest for this tag and asset (yet)"),
                    }
                }
            }
        }
        assert!(
            compared_gtahub > 0,
            "nothing could be compared between git.larpcity.xyz and git.gtahub.st"
        );
        if github.is_some() {
            assert!(compared_github > 0, "nothing could be compared with GitHub");
        }
    }
}
