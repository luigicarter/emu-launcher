//! Where larp is: the install the launcher updates, the larp the user
//! already has somewhere, a source build, or none (or one that was moved).
//! Pure decisions and the folder rules of the Setup tab's pickers; the tab
//! draws them ([`crate::larp_install`], [`crate::larp_setup_tab`]).
//!
//! The rule: an existing package install is updated where it is, wherever the
//! user put it; a source clone is never installed over; and a fresh install
//! goes where the user says.

use std::path::{Path, PathBuf};

use crate::larp_release::{self as release, Flavor};
use crate::larp_update::is_larp_repo;
use crate::settings::{self, Settings};

/// What the settings point at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// A release package (`bin\larp.exe` with a `BUILD.txt` or the launcher's
    /// marker beside it), at `root`, wherever that is.
    Package { root: PathBuf },
    /// A source clone (`.larp-root`), with its built larp.exe when there is
    /// one.
    Source {
        clone: PathBuf,
        exe: Option<PathBuf>,
    },
    /// A larp.exe that is neither (picked by hand).
    Custom { exe: PathBuf },
    /// What was chosen is gone: moved or deleted.
    Missing { old: PathBuf },
    /// Nothing is chosen and nothing is in the default folder.
    None,
}

/// The chosen larp.exe or install folder that no longer exists, when nothing
/// resolves.
fn missing_path(settings: &Settings) -> Option<PathBuf> {
    if let Some(exe) = &settings.larp_exe
        && !exe.is_file()
    {
        return Some(exe.clone());
    }
    settings
        .larp_home
        .as_ref()
        .filter(|home| !home.exists())
        .cloned()
}

/// Sorts the settings into a [`Kind`].
pub fn classify(settings: &Settings) -> Kind {
    classify_with(
        settings,
        settings.resolved_larp_exe(),
        settings.resolved_larp_repo(),
    )
}

/// [`classify`] with the resolved larp.exe and clone given.
pub fn classify_with(settings: &Settings, exe: Option<PathBuf>, repo: Option<PathBuf>) -> Kind {
    match exe {
        Some(exe) => {
            if let Some(root) = release::package_root(&exe) {
                Kind::Package { root }
            } else if let Some(clone) = repo {
                Kind::Source {
                    clone,
                    exe: Some(exe),
                }
            } else {
                Kind::Custom { exe }
            }
        }
        None => {
            if let Some(clone) = repo {
                Kind::Source { clone, exe: None }
            } else if let Some(old) = missing_path(settings) {
                Kind::Missing { old }
            } else {
                Kind::None
            }
        }
    }
}

/// "larp was moved or deleted: <old path>".
pub fn moved_message(old: &Path) -> String {
    format!("larp was moved or deleted: {}", old.display())
}

// ---------------------------------------------------------------------------
// What a picked folder is.

fn norm(path: &Path) -> String {
    path.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

/// Whether `root` is a package install: `bin\larp.exe` and a `BUILD.txt` or
/// the launcher's marker beside `bin`.
pub fn is_package_root(root: &Path) -> bool {
    release::package_root(&root.join("bin").join("larp.exe")).is_some()
}

/// The package install a picked folder is, or holds: the folder itself, its
/// `bin` folder's parent, or its `Larp` folder (the zip's own top folder).
pub fn find_package(picked: &Path) -> Option<PathBuf> {
    let mut candidates = vec![picked.to_path_buf()];
    if picked
        .file_name()
        .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("bin"))
        && let Some(parent) = picked.parent()
    {
        candidates.push(parent.to_path_buf());
    }
    candidates.push(picked.join("Larp"));
    candidates.into_iter().find(|root| is_package_root(root))
}

/// What a folder picked for "I already have larp…" is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    Package { root: PathBuf },
    Source { clone: PathBuf },
}

/// Checks a picked folder: a package root, its `bin\`, a folder containing
/// `Larp\`, or a source clone. Anything else is a message for the user.
pub fn validate_existing(picked: &Path) -> Result<Found, String> {
    if let Some(root) = find_package(picked) {
        return Ok(Found::Package { root });
    }
    if is_larp_repo(picked) {
        return Ok(Found::Source {
            clone: picked.to_path_buf(),
        });
    }
    Err(format!(
        "No larp found in {}. Pick larp's folder (the one with bin\\larp.exe and BUILD.txt, or a folder that holds Larp\\), or a source clone.",
        picked.display()
    ))
}

/// `home_choice`: `None` when `picked` is the default home.
fn home_setting(picked: PathBuf) -> Option<PathBuf> {
    (norm(&picked) != norm(&settings::larp_home())).then_some(picked)
}

/// Points the launcher at a larp the user already has.
pub fn apply_found(settings: &mut Settings, found: &Found) {
    match found {
        Found::Package { root } => {
            settings.larp_home = home_setting(root.clone());
            settings.larp_exe = None;
        }
        Found::Source { clone } => {
            settings.larp_repo = Some(clone.clone());
            let built = crate::larp_update::built_exe(clone);
            settings.larp_exe = built.is_file().then_some(built);
        }
    }
}

/// Where a fresh install goes, from the folder the user picked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallTarget {
    pub root: PathBuf,
    /// A larp package is already there: it is updated, not installed fresh.
    pub existing: bool,
    /// What to tell the user about the choice.
    pub note: Option<String>,
}

fn is_empty_or_missing(path: &Path) -> bool {
    match std::fs::read_dir(path) {
        Ok(mut entries) => entries.next().is_none(),
        Err(_) => !path.exists(),
    }
}

/// The rules for the folder picked for "Install larp…": a source clone is
/// refused; a package (the folder, its `bin\`'s parent, or the `Larp\` in it)
/// is the one to update; an empty or missing folder is installed into; a
/// non-empty folder that is not larp gets a `Larp` folder inside it.
pub fn install_target(picked: &Path) -> Result<InstallTarget, String> {
    if is_larp_repo(picked) {
        return Err(
            "That folder is a larp source clone; the download is never installed over it. Pick another folder."
                .to_string(),
        );
    }
    if let Some(root) = find_package(picked) {
        return Ok(InstallTarget {
            note: Some(format!(
                "larp is already there: updating {}",
                root.display()
            )),
            root,
            existing: true,
        });
    }
    if is_empty_or_missing(picked) {
        return Ok(InstallTarget {
            root: picked.to_path_buf(),
            existing: false,
            note: None,
        });
    }
    let inner = picked.join("Larp");
    if is_larp_repo(&inner) || !is_empty_or_missing(&inner) {
        return Err(format!(
            "{} is not empty and is not larp. Pick an empty folder.",
            inner.display()
        ));
    }
    Ok(InstallTarget {
        note: Some(format!(
            "{} is not empty, so larp goes into {}",
            picked.display(),
            inner.display()
        )),
        root: inner,
        existing: false,
    })
}

/// Makes the target the install folder: it is created, the chosen larp.exe
/// (stale now) and a source clone choice are forgotten.
pub fn apply_install_target(settings: &mut Settings, target: &InstallTarget) {
    let _ = std::fs::create_dir_all(&target.root);
    settings.larp_home = home_setting(target.root.clone());
    settings.larp_exe = None;
    settings.larp_repo = None;
}

/// What the Launch tab's larp.exe Browse picked: a larp.exe (a package's
/// also sets the install folder) or a folder that holds larp ([`validate_existing`]).
pub fn apply_browsed(settings: &mut Settings, picked: &Path) -> Result<(), String> {
    if picked.is_dir() {
        let found = validate_existing(picked)?;
        apply_found(settings, &found);
        return Ok(());
    }
    if !picked.is_file() {
        return Err(format!("{} is not there", picked.display()));
    }
    settings.larp_exe = Some(picked.to_path_buf());
    if let Some(root) = release::package_root(picked) {
        settings.larp_home = home_setting(root);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Looking for a larp the user forgot about.

/// A package install found by the scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub root: PathBuf,
    pub tag: String,
    pub build: Flavor,
}

impl Candidate {
    /// "Found larp v1.1.2-amd (AMD) at D:\Games\Larp".
    pub fn text(&self) -> String {
        format!(
            "Found larp {} ({}) at {}",
            self.tag,
            self.build.label(),
            self.root.display()
        )
    }
}

/// How many finds are shown.
pub const MAX_FOUND: usize = 5;

/// Looks in a fixed list of places (no recursion): in each base folder, the
/// entries whose name starts with "larp" (any case), for `<entry>\bin\larp.exe`
/// and then `<entry>\Larp\bin\larp.exe`. Only package installs count. Newest
/// tag first, at most [`MAX_FOUND`]; a base that cannot be read is skipped.
pub fn detect(bases: &[PathBuf]) -> Vec<Candidate> {
    let mut found: Vec<Candidate> = Vec::new();
    for base in bases {
        let Ok(entries) = std::fs::read_dir(base) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if !name.starts_with("larp") || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let path = entry.path();
            for root in [path.clone(), path.join("Larp")] {
                if !is_package_root(&root) {
                    continue;
                }
                if let Some(installed) = release::read_installed(&root)
                    && !found.iter().any(|c| norm(&c.root) == norm(&root))
                {
                    found.push(Candidate {
                        root,
                        tag: installed.tag,
                        build: installed.build,
                    });
                }
                break;
            }
        }
    }
    found.sort_by(|a, b| release::compare_versions(&b.tag, &a.tag));
    found.truncate(MAX_FOUND);
    found
}

/// The places the scan looks in on this PC: Downloads, Desktop and Documents
/// of the user, the root of each fixed drive and its `Games` folder.
pub fn default_bases() -> Vec<PathBuf> {
    let mut bases = Vec::new();
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let profile = PathBuf::from(profile);
        for name in ["Downloads", "Desktop", "Documents"] {
            bases.push(profile.join(name));
        }
    }
    bases.push(settings::documents_dir());
    for letter in 'A'..='Z' {
        let root = PathBuf::from(format!("{letter}:\\"));
        if is_fixed_drive(&root) {
            bases.push(root.join("Games"));
            bases.push(root);
        }
    }
    let mut seen = Vec::new();
    bases.retain(|base| {
        let key = norm(base);
        let fresh = !seen.contains(&key);
        seen.push(key);
        fresh
    });
    bases
}

/// Whether `root` (`C:\`) is a fixed disk (not a network, removable or
/// optical drive, which can be slow to ask).
fn is_fixed_drive(root: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows::core::PCWSTR;
    let wide: Vec<u16> = root.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: `wide` is a NUL-terminated string that lives through the call.
    let kind = unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) };
    kind == 3 // DRIVE_FIXED
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("dirs");
        std::fs::write(path, text).expect("a file");
    }

    /// A package install at `root` of the given tag.
    fn package(root: &Path, tag: &str) {
        touch(&root.join("bin").join("larp.exe"), "MZ");
        touch(
            &root.join("BUILD.txt"),
            &format!("larp {tag} [AMD] - test\n"),
        );
    }

    fn clone_at(root: &Path) {
        touch(&root.join(".larp-root"), "");
        std::fs::create_dir_all(root.join(".git")).expect("git");
    }

    fn with_home(home: &Path) -> Settings {
        Settings {
            larp_home: Some(home.to_path_buf()),
            ..Default::default()
        }
    }

    // -- the active install root -------------------------------------------------

    #[test]
    fn the_install_root_is_the_package_the_chosen_exe_belongs_to_wherever_it_is() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let moved = dir.path().join("friends-folder").join("Larp");
        package(&moved, "v1.1.2-amd");
        let default_home = dir.path().join("default-home");
        // The exe is chosen; larp_home still points at the default.
        let settings = Settings {
            larp_exe: Some(moved.join("bin").join("larp.exe")),
            larp_home: Some(default_home.clone()),
            ..Default::default()
        };
        assert_eq!(settings.larp_install_root(), moved);
        assert_eq!(
            classify(&settings),
            Kind::Package {
                root: moved.clone()
            }
        );
        // No exe chosen: the home decides.
        let home = dir.path().join("home");
        package(&home, "v1.1.5-amd");
        assert_eq!(with_home(&home).larp_install_root(), home);
        assert_eq!(
            classify(&with_home(&home)),
            Kind::Package { root: home.clone() }
        );
        // The default home (nothing chosen) in the unit tests.
        let plain = Settings::default();
        assert_eq!(plain.larp_install_root(), settings::larp_home());
        assert_eq!(classify(&plain), Kind::None);
        // An install in the settings' home with a chosen exe elsewhere that is
        // a package: the exe's root wins.
        let both = Settings {
            larp_exe: Some(moved.join("bin").join("larp.exe")),
            larp_home: Some(home.clone()),
            ..Default::default()
        };
        assert_eq!(both.larp_install_root(), moved);
    }

    #[test]
    fn a_source_build_is_never_the_install_root_and_a_custom_exe_is_told_apart() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let clone = dir.path().join("larp-src");
        clone_at(&clone);
        touch(&clone.join("target").join("release").join("larp.exe"), "MZ");
        let home = dir.path().join("official");
        let settings = Settings {
            larp_exe: Some(clone.join("target").join("release").join("larp.exe")),
            larp_repo: Some(clone.clone()),
            larp_home: Some(home.clone()),
            ..Default::default()
        };
        // The root is the install folder (the settings' home), not the clone.
        assert_eq!(settings.larp_install_root(), home);
        assert_eq!(
            classify(&settings),
            Kind::Source {
                clone: clone.clone(),
                exe: Some(clone.join("target").join("release").join("larp.exe")),
            }
        );
        // An unbuilt clone still is a source build.
        let unbuilt = dir.path().join("unbuilt");
        clone_at(&unbuilt);
        let settings = Settings {
            larp_repo: Some(unbuilt.clone()),
            larp_home: Some(dir.path().join("elsewhere")),
            ..Default::default()
        };
        assert_eq!(
            classify(&settings),
            Kind::Source {
                clone: unbuilt,
                exe: None
            }
        );
        // A lone larp.exe that is neither.
        let lone = dir.path().join("lone").join("larp.exe");
        touch(&lone, "MZ");
        let settings = Settings {
            larp_exe: Some(lone.clone()),
            larp_home: Some(home.clone()),
            ..Default::default()
        };
        assert_eq!(classify(&settings), Kind::Custom { exe: lone });
        assert_eq!(settings.larp_install_root(), home);
    }

    #[test]
    fn a_larp_that_was_moved_or_deleted_says_so_and_a_fresh_empty_folder_does_not() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let gone_exe = dir
            .path()
            .join("old")
            .join("Larp")
            .join("bin")
            .join("larp.exe");
        let settings = Settings {
            larp_exe: Some(gone_exe.clone()),
            larp_home: Some(dir.path().join("home-not-made")),
            ..Default::default()
        };
        assert_eq!(
            classify(&settings),
            Kind::Missing {
                old: gone_exe.clone()
            }
        );
        assert_eq!(
            moved_message(&gone_exe),
            format!("larp was moved or deleted: {}", gone_exe.display())
        );
        // Only an install folder that is gone.
        let gone_home = dir.path().join("moved-home");
        assert_eq!(
            classify(&with_home(&gone_home)),
            Kind::Missing { old: gone_home }
        );
        // An install folder that exists but is empty: nothing yet, not lost.
        let empty = dir.path().join("empty");
        std::fs::create_dir_all(&empty).expect("empty");
        assert_eq!(classify(&with_home(&empty)), Kind::None);
        // A chosen exe that is gone while a package stands in the home: that
        // package resolves.
        let home = dir.path().join("home");
        package(&home, "v1.1.2-amd");
        let settings = Settings {
            larp_exe: Some(gone_exe),
            larp_home: Some(home.clone()),
            ..Default::default()
        };
        assert_eq!(classify(&settings), Kind::Package { root: home });
    }

    // -- the folder rules -----------------------------------------------------------

    #[test]
    fn a_picked_install_folder_that_is_empty_or_missing_is_installed_into() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let missing = dir.path().join("not-yet");
        assert_eq!(
            install_target(&missing),
            Ok(InstallTarget {
                root: missing.clone(),
                existing: false,
                note: None
            })
        );
        let empty = dir.path().join("empty");
        std::fs::create_dir_all(&empty).expect("empty");
        let target = install_target(&empty).expect("a target");
        assert_eq!((target.root.clone(), target.existing), (empty, false));
    }

    #[test]
    fn a_picked_folder_that_is_larp_or_holds_larp_is_the_one_to_update() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let root = dir.path().join("mine");
        package(&root, "v1.1.2-amd");
        let direct = install_target(&root).expect("a target");
        assert_eq!((direct.root.clone(), direct.existing), (root.clone(), true));
        assert!(
            direct
                .note
                .as_deref()
                .is_some_and(|n| n.contains("updating"))
        );
        // The bin folder of it.
        assert_eq!(
            install_target(&root.join("bin")).expect("a target").root,
            root
        );
        // A folder that holds Larp\ (the zip's own top folder).
        let outer = dir.path().join("unzipped");
        package(&outer.join("Larp"), "v1.1.2-amd");
        let inner = install_target(&outer).expect("a target");
        assert_eq!((inner.root, inner.existing), (outer.join("Larp"), true));
    }

    #[test]
    fn a_non_empty_folder_that_is_not_larp_gets_a_larp_folder_inside_and_says_so() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let busy = dir.path().join("Games");
        touch(&busy.join("something.txt"), "x");
        let target = install_target(&busy).expect("a target");
        assert_eq!(target.root, busy.join("Larp"));
        assert!(!target.existing);
        assert!(
            target
                .note
                .as_deref()
                .is_some_and(|n| n.contains("is not empty, so larp goes into")),
            "{:?}",
            target.note
        );
        // A Larp folder there that is not larp: refused.
        touch(&busy.join("Larp").join("their-file.txt"), "x");
        assert!(install_target(&busy).is_err());
    }

    #[test]
    fn a_source_clone_is_never_installed_over() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let clone = dir.path().join("larp");
        clone_at(&clone);
        let error = install_target(&clone).expect_err("refused");
        assert!(error.contains("source clone"), "{error}");
        // Nor its Larp folder when it is one.
        let outer = dir.path().join("outer");
        touch(&outer.join("a.txt"), "x");
        clone_at(&outer.join("Larp"));
        assert!(install_target(&outer).is_err());
    }

    #[test]
    fn i_already_have_larp_accepts_a_package_root_its_bin_a_larp_parent_or_a_clone() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let root = dir.path().join("friend").join("Larp");
        package(&root, "v1.1.2-amd");
        for picked in [root.clone(), root.join("bin"), dir.path().join("friend")] {
            assert_eq!(
                validate_existing(&picked),
                Ok(Found::Package { root: root.clone() }),
                "{}",
                picked.display()
            );
        }
        let clone = dir.path().join("src");
        clone_at(&clone);
        assert_eq!(
            validate_existing(&clone),
            Ok(Found::Source {
                clone: clone.clone()
            })
        );
        // A folder with no larp: a clear message that names it.
        let nothing = dir.path().join("photos");
        touch(&nothing.join("a.jpg"), "x");
        let error = validate_existing(&nothing).expect_err("no larp");
        assert!(
            error.starts_with(&format!("No larp found in {}", nothing.display())),
            "{error}"
        );
        // A larp.exe without BUILD.txt or the marker is not a package.
        let bare = dir.path().join("bare");
        touch(&bare.join("bin").join("larp.exe"), "MZ");
        assert!(validate_existing(&bare).is_err());
    }

    #[test]
    fn applying_a_found_larp_or_an_install_target_sets_the_settings() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let root = dir.path().join("friend").join("Larp");
        package(&root, "v1.1.2-amd");
        // I already have larp (a package): the home, and no stale exe.
        let mut settings = Settings {
            larp_exe: Some(dir.path().join("stale").join("larp.exe")),
            ..Default::default()
        };
        apply_found(&mut settings, &Found::Package { root: root.clone() });
        assert_eq!(settings.larp_home.as_deref(), Some(root.as_path()));
        assert_eq!(settings.larp_exe, None);
        assert_eq!(settings.larp_install_root(), root);
        // A clone: its built exe and the clone.
        let clone = dir.path().join("src");
        clone_at(&clone);
        touch(&clone.join("target").join("release").join("larp.exe"), "MZ");
        apply_found(
            &mut settings,
            &Found::Source {
                clone: clone.clone(),
            },
        );
        assert_eq!(settings.larp_repo.as_deref(), Some(clone.as_path()));
        assert_eq!(
            settings.larp_exe,
            Some(clone.join("target").join("release").join("larp.exe"))
        );
        // Install here: the folder is made, the stale exe and clone forgotten.
        let target = InstallTarget {
            root: dir.path().join("new").join("larp"),
            existing: false,
            note: None,
        };
        apply_install_target(&mut settings, &target);
        assert!(target.root.is_dir());
        assert_eq!(settings.larp_home.as_deref(), Some(target.root.as_path()));
        assert_eq!(
            (settings.larp_exe.clone(), settings.larp_repo.clone()),
            (None, None)
        );
        // Picking the default folder is stored as "not chosen".
        let default = InstallTarget {
            root: settings::larp_home(),
            existing: false,
            note: None,
        };
        let mut other = Settings {
            larp_home: Some(dir.path().join("x")),
            ..Default::default()
        };
        let created = settings::larp_home();
        apply_install_target(&mut other, &default);
        assert_eq!(other.larp_home, None);
        let _ = std::fs::remove_dir(&created);
    }

    #[test]
    fn browsing_to_a_packages_exe_or_root_sets_the_install_folder() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let root = dir.path().join("moved").join("Larp");
        package(&root, "v1.1.2-amd");
        // The exe: both the chosen exe and the install folder.
        let mut settings = Settings::default();
        apply_browsed(&mut settings, &root.join("bin").join("larp.exe")).expect("ok");
        assert_eq!(settings.larp_exe, Some(root.join("bin").join("larp.exe")));
        assert_eq!(settings.larp_home.as_deref(), Some(root.as_path()));
        // The package root folder.
        let mut settings = Settings::default();
        apply_browsed(&mut settings, &root).expect("ok");
        assert_eq!(settings.larp_home.as_deref(), Some(root.as_path()));
        assert_eq!(settings.larp_install_root(), root);
        // A lone exe sets only the exe.
        let lone = dir.path().join("lone").join("larp.exe");
        touch(&lone, "MZ");
        let mut settings = Settings::default();
        apply_browsed(&mut settings, &lone).expect("ok");
        assert_eq!(
            (settings.larp_exe.clone(), settings.larp_home.clone()),
            (Some(lone), None)
        );
        // Nothing there: a message.
        assert!(apply_browsed(&mut settings, &dir.path().join("nope")).is_err());
        assert!(apply_browsed(&mut settings, dir.path()).is_err());
    }

    // -- the scan ---------------------------------------------------------------------

    #[test]
    fn the_scan_finds_larp_in_the_two_places_and_ignores_the_rest() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let base = dir.path().join("Downloads");
        package(
            &base.join("larp-v1.1.2-amd-FULL").join("Larp"),
            "v1.1.2-amd",
        );
        package(&base.join("Larp"), "v1.1.5-amd");
        // Ignored: not named larp, a source clone, a folder with no package,
        // a package that is not under a larp* entry, a file named larp.
        package(&base.join("random").join("Larp"), "v9.9.9");
        clone_at(&base.join("larp-src"));
        touch(&base.join("larp-notes").join("a.txt"), "x");
        touch(&base.join("larp.zip"), "x");
        // Deeper than two levels is not looked at.
        package(&base.join("larp-old").join("sub").join("Larp"), "v8.8.8");
        // Another base, with the same install again and one more.
        let games = dir.path().join("Games");
        package(&games.join("LARP"), "v1.0.11");
        let found = detect(&[base.clone(), games.clone(), dir.path().join("missing-base")]);
        let tags: Vec<&str> = found.iter().map(|c| c.tag.as_str()).collect();
        assert_eq!(tags, ["v1.1.5-amd", "v1.1.2-amd", "v1.0.11"], "{found:?}");
        assert_eq!(found[0].root, base.join("Larp"));
        assert_eq!(
            found[1].root,
            base.join("larp-v1.1.2-amd-FULL").join("Larp")
        );
        assert_eq!(found[0].build, Flavor::Amd);
        assert_eq!(
            found[0].text(),
            format!(
                "Found larp v1.1.5-amd (AMD) at {}",
                base.join("Larp").display()
            )
        );
        // The same base twice finds each once.
        assert_eq!(detect(&[base.clone(), base]).len(), 2);
    }

    #[test]
    fn the_scan_keeps_at_most_five_newest_first() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let base = dir.path().join("Documents");
        for minor in 1..=8 {
            package(
                &base.join(format!("larp-{minor}")).join("Larp"),
                &format!("v1.{minor}.0"),
            );
        }
        let found = detect(&[base]);
        assert_eq!(found.len(), MAX_FOUND);
        let tags: Vec<&str> = found.iter().map(|c| c.tag.as_str()).collect();
        assert_eq!(tags, ["v1.8.0", "v1.7.0", "v1.6.0", "v1.5.0", "v1.4.0"]);
    }

    #[test]
    fn the_default_places_are_the_users_folders_and_the_fixed_drives() {
        let bases = default_bases();
        // No duplicates.
        let mut keys: Vec<String> = bases.iter().map(|b| norm(b)).collect();
        let count = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), count, "{bases:?}");
        // Every entry is a Games folder, a drive root or one of the user's.
        assert!(
            bases.iter().any(|b| {
                let name = b.file_name().map(|n| n.to_string_lossy().to_lowercase());
                matches!(
                    name.as_deref(),
                    Some("downloads" | "desktop" | "documents" | "games")
                )
            }),
            "{bases:?}"
        );
        // The system drive is fixed.
        let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
        assert!(is_fixed_drive(Path::new(&format!("{system}\\"))));
        assert!(!is_fixed_drive(Path::new("\\\\no-such-host\\share\\")));
    }
}
