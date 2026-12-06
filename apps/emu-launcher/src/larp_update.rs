//! The engine behind keeping larp up to date: finding larp's git clone,
//! reading its state, checking upstream for new releases, planning an update
//! and running it (a fast-forward pull and a locked release build) on a
//! background thread.
//!
//! It only ever fetches and fast-forwards. It never pushes, commits, merges
//! or resets: a clone with local changes or local commits is refused, not
//! touched. Every command runs without a console window.

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use windows::Win32::System::SystemInformation::GetLocalTime;

/// The file that marks the root of larp's source tree.
pub const ROOT_MARKER: &str = ".larp-root";

/// How long a `git fetch` may take.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a quick local git command may take.
const GIT_TIMEOUT: Duration = Duration::from_secs(30);

/// The most new commits listed.
pub const MAX_COMMITS: usize = 50;

/// How often the Setup tab looks for updates by itself.
pub const AUTO_CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The runtime files beside larp.exe that every update and build must leave.
pub const RUNTIME_FILES: [&str; 3] = ["D3D12", "fsr", "SDL3.dll"];

// ---------------------------------------------------------------------------
// Locating the repo.

/// Whether `path` is larp's source tree: a git repository (`.git`, a folder
/// or a worktree's file) with the `.larp-root` marker.
pub fn is_larp_repo(path: &Path) -> bool {
    path.join(".git").exists() && path.join(ROOT_MARKER).is_file()
}

/// Where larp's clone is: the chosen folder when it is a larp repo; else the
/// nearest folder above `larp_exe` that is one (`target\release\larp.exe` →
/// the root); else `default` (larp's home) when that is one; else `None`.
pub fn locate_repo(
    chosen: Option<&Path>,
    larp_exe: Option<&Path>,
    default: &Path,
) -> Option<PathBuf> {
    if let Some(chosen) = chosen
        && is_larp_repo(chosen)
    {
        return Some(chosen.to_path_buf());
    }
    if let Some(exe) = larp_exe
        && let Some(found) = exe.ancestors().skip(1).find(|dir| is_larp_repo(dir))
    {
        return Some(found.to_path_buf());
    }
    is_larp_repo(default).then(|| default.to_path_buf())
}

/// The larp.exe the repo builds.
pub fn built_exe(repo: &Path) -> PathBuf {
    repo.join("target").join("release").join("larp.exe")
}

// ---------------------------------------------------------------------------
// Running commands.

/// What a finished command left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Captured {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Captured {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

/// A command in `dir` with no console window, no prompts, and the rustup
/// settings a build must have: no toolchain override (the repo's
/// `rust-toolchain.toml` decides) and no silent download of a missing one.
fn command(program: &str, args: &[&str], dir: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .env_remove("RUSTUP_TOOLCHAIN")
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null());
    command
}

/// Reads a pipe to the end on its own thread.
fn drain<R: Read + Send + 'static>(pipe: R) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut pipe = pipe;
        let _ = pipe.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// Runs `command` to the end, capturing both streams, killing it (and what
/// it started) when it takes longer than `timeout`.
fn capture(mut command: Command, timeout: Duration) -> Result<Captured, String> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| format!("could not start: {error}"))?;
    let stdout = child.stdout.take().map(drain);
    let stderr = child.stderr.take().map(drain);
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                kill_tree(child.id());
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("timed out after {} s", timeout.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(error) => return Err(format!("waiting failed: {error}")),
        }
    };
    Ok(Captured {
        code: status.code(),
        stdout: stdout.and_then(|h| h.join().ok()).unwrap_or_default(),
        stderr: stderr.and_then(|h| h.join().ok()).unwrap_or_default(),
    })
}

/// Kills a process and everything it started (`cargo` starts `rustc`).
fn kill_tree(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// `git <args>` in `repo`; its trimmed stdout, or why it failed.
fn git(repo: &Path, args: &[&str], timeout: Duration) -> Result<String, String> {
    let out = capture(command("git", args, repo), timeout)?;
    if out.success() {
        Ok(out.stdout.trim_end().to_string())
    } else {
        let why = out.stderr.trim();
        Err(format!(
            "git {} failed ({}){}",
            args.join(" "),
            out.code
                .map_or("no exit code".to_string(), |c| format!("exit {c}")),
            if why.is_empty() {
                String::new()
            } else {
                format!(": {why}")
            }
        ))
    }
}

// ---------------------------------------------------------------------------
// Parsing git's output.

/// One commit: its short hash and subject.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub hash: String,
    pub subject: String,
}

/// The paths of `git status --porcelain` lines (a rename shows its new path).
pub fn parse_status(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| line.len() > 3)
        .map(|line| {
            let path = &line[3..];
            path.rsplit_once(" -> ")
                .map_or(path, |(_, new)| new)
                .trim_matches('"')
                .to_string()
        })
        .collect()
}

/// Commits from `git log --format=%h%x09%s`, one per line, in the order
/// given; blank or malformed lines are skipped.
pub fn parse_commits(text: &str) -> Vec<Commit> {
    text.lines()
        .filter_map(|line| {
            let (hash, subject) = line.split_once('\t')?;
            (!hash.trim().is_empty()).then(|| Commit {
                hash: hash.trim().to_string(),
                subject: subject.trim().to_string(),
            })
        })
        .collect()
}

/// `(ahead, behind)` from `git rev-list --left-right --count HEAD...<up>`
/// (`<left>\t<right>`: commits only on HEAD, then only on the upstream).
pub fn parse_left_right(text: &str) -> Option<(usize, usize)> {
    let mut numbers = text.split_whitespace().map(|n| n.parse::<usize>().ok());
    let ahead = numbers.next()??;
    let behind = numbers.next()??;
    numbers.next().is_none().then_some((ahead, behind))
}

/// Tag names, one per line.
pub fn parse_tags(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// The tags in `upstream` that `head` does not have, in the order given.
pub fn new_tags(upstream: &[String], head: &[String]) -> Vec<String> {
    upstream
        .iter()
        .filter(|tag| !head.contains(tag))
        .cloned()
        .collect()
}

/// The tags a failed `git fetch --tags` refused to move, when that is the
/// whole failure: every `[rejected]` line is a tag that "would clobber an
/// existing tag" and no `fatal:` or other `error:` line is there. `None`
/// for any other failure (or no rejected tag at all).
pub fn tag_clobbers(stderr: &str) -> Option<Vec<String>> {
    let mut tags = Vec::new();
    for line in stderr.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("! [rejected]") {
            if !rest.contains("would clobber existing tag") {
                return None;
            }
            tags.push(rest.split_whitespace().next()?.to_string());
        } else if line.starts_with("fatal:")
            || (line.starts_with("error:")
                && !line.starts_with("error: some local refs could not be updated"))
        {
            return None;
        }
    }
    (!tags.is_empty()).then_some(tags)
}

// ---------------------------------------------------------------------------
// The repo's state.

/// What the clone is at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoState {
    /// The checked-out branch (`None`: a detached HEAD).
    pub branch: Option<String>,
    /// HEAD's short hash.
    pub head: String,
    pub head_subject: String,
    /// The tag at HEAD, else the nearest one before it.
    pub head_tag: Option<String>,
    /// The branch's upstream, such as `origin/amd-test`.
    pub upstream: Option<String>,
    /// Whether `git status --porcelain` lists anything.
    pub dirty: bool,
    /// The paths it lists.
    pub changes: Vec<String>,
    /// When `target\release\larp.exe` was last written.
    pub exe_built: Option<SystemTime>,
}

/// Reads the clone's state with plain git commands.
pub fn repo_state(repo: &Path) -> Result<RepoState, String> {
    let branch = git(
        repo,
        &["symbolic-ref", "--short", "-q", "HEAD"],
        GIT_TIMEOUT,
    )
    .ok()
    .filter(|b| !b.is_empty());
    let head = git(repo, &["rev-parse", "--short", "HEAD"], GIT_TIMEOUT)?;
    let head_subject = git(repo, &["log", "-1", "--format=%s"], GIT_TIMEOUT)?;
    let head_tag = git(repo, &["describe", "--tags", "--exact-match"], GIT_TIMEOUT)
        .or_else(|_| git(repo, &["describe", "--tags", "--abbrev=0"], GIT_TIMEOUT))
        .ok()
        .filter(|t| !t.is_empty());
    let upstream = git(
        repo,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
        GIT_TIMEOUT,
    )
    .ok()
    .filter(|u| !u.is_empty());
    let status = git(repo, &["status", "--porcelain"], GIT_TIMEOUT)?;
    let changes = parse_status(&status);
    Ok(RepoState {
        branch,
        head,
        head_subject,
        head_tag,
        upstream,
        dirty: !changes.is_empty(),
        changes,
        exe_built: std::fs::metadata(built_exe(repo))
            .and_then(|meta| meta.modified())
            .ok(),
    })
}

// ---------------------------------------------------------------------------
// Checking for updates.

/// What upstream has that the clone does not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateStatus {
    pub checked_at: SystemTime,
    /// Commits upstream has that HEAD does not.
    pub behind: usize,
    /// Commits HEAD has that upstream does not.
    pub ahead: usize,
    /// The new commits, newest first, at most [`MAX_COMMITS`].
    pub commits: Vec<Commit>,
    /// Tags upstream has that HEAD does not, newest first.
    pub new_tags: Vec<String>,
    /// Why the check failed, when it did (the counts are then zero).
    pub error: Option<String>,
    /// Something the check worked around: upstream moved a tag the clone
    /// already has (the local tag was kept).
    pub warning: Option<String>,
}

impl UpdateStatus {
    fn failed(error: String) -> UpdateStatus {
        UpdateStatus {
            checked_at: SystemTime::now(),
            behind: 0,
            ahead: 0,
            commits: Vec::new(),
            new_tags: Vec::new(),
            error: Some(error),
            warning: None,
        }
    }
}

/// Looks for updates: `git fetch --tags origin` (read-only upstream traffic
/// bounded by [`FETCH_TIMEOUT`]; it changes `.git` only, never the working
/// tree), then counts and lists what the upstream branch has that HEAD does
/// not. A problem comes back in `error`.
pub fn check(repo: &Path) -> UpdateStatus {
    check_with(repo, FETCH_TIMEOUT)
}

/// [`check`] with the fetch's time limit given.
pub fn check_with(repo: &Path, fetch_timeout: Duration) -> UpdateStatus {
    match try_check(repo, fetch_timeout) {
        Ok(status) => status,
        Err(error) => UpdateStatus::failed(error),
    }
}

fn try_check(repo: &Path, fetch_timeout: Duration) -> Result<UpdateStatus, String> {
    let upstream = git(
        repo,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
        GIT_TIMEOUT,
    )
    .map_err(|_| "the current branch has no upstream to check".to_string())?;
    // `--tags` makes git refuse (exit 1) to move a tag upstream has moved;
    // the branches are fetched all the same. That alone is not a failure.
    let fetched = capture(
        command("git", &["fetch", "--tags", "origin"], repo),
        fetch_timeout,
    )?;
    let mut warning = None;
    if !fetched.success() {
        match tag_clobbers(&fetched.stderr) {
            Some(tags) => {
                warning = Some(format!(
                    "upstream moved the tag{} {}; your local {} kept",
                    if tags.len() == 1 { "" } else { "s" },
                    tags.join(", "),
                    if tags.len() == 1 {
                        "tag was"
                    } else {
                        "tags were"
                    }
                ));
            }
            None => {
                let why = fetched.stderr.trim();
                return Err(format!(
                    "git fetch --tags origin failed ({}){}",
                    fetched
                        .code
                        .map_or("no exit code".to_string(), |c| format!("exit {c}")),
                    if why.is_empty() {
                        String::new()
                    } else {
                        format!(": {why}")
                    }
                ));
            }
        }
    }
    compute_status(repo, &upstream, warning)
}

/// What the upstream branch (as last fetched) has that HEAD does not, and
/// the reverse, from the refs as they are: no network, no fetch. The Setup
/// tab uses it on start and after an update.
pub fn check_local(repo: &Path) -> UpdateStatus {
    let upstream = git(
        repo,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
        GIT_TIMEOUT,
    )
    .map_err(|_| "the current branch has no upstream to check".to_string());
    match upstream.and_then(|upstream| compute_status(repo, &upstream, None)) {
        Ok(status) => status,
        Err(error) => UpdateStatus::failed(error),
    }
}

/// The counts, new commits and new tags of `HEAD` against `upstream`.
fn compute_status(
    repo: &Path,
    upstream: &str,
    warning: Option<String>,
) -> Result<UpdateStatus, String> {
    let counts = git(
        repo,
        &[
            "rev-list",
            "--left-right",
            "--count",
            &format!("HEAD...{upstream}"),
        ],
        GIT_TIMEOUT,
    )?;
    let (ahead, behind) =
        parse_left_right(&counts).ok_or_else(|| format!("unreadable counts: {counts}"))?;
    let max = format!("-n{MAX_COMMITS}");
    let log = git(
        repo,
        &[
            "log",
            "--format=%h%x09%s",
            &max,
            &format!("HEAD..{upstream}"),
        ],
        GIT_TIMEOUT,
    )?;
    let upstream_tags = parse_tags(&git(
        repo,
        &["tag", "--sort=-creatordate", "--merged", upstream],
        GIT_TIMEOUT,
    )?);
    let head_tags = parse_tags(&git(repo, &["tag", "--merged", "HEAD"], GIT_TIMEOUT)?);
    Ok(UpdateStatus {
        checked_at: SystemTime::now(),
        behind,
        ahead,
        commits: parse_commits(&log),
        new_tags: new_tags(&upstream_tags, &head_tags),
        error: None,
        warning,
    })
}

// ---------------------------------------------------------------------------
// The tools an update needs.

/// One tool: its version line, or why it is missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolStatus {
    Found(String),
    Missing(String),
}

impl ToolStatus {
    pub fn found(&self) -> bool {
        matches!(self, ToolStatus::Found(_))
    }

    /// The version line, or `missing`.
    pub fn text(&self) -> String {
        match self {
            ToolStatus::Found(version) => version.clone(),
            ToolStatus::Missing(_) => "missing".to_string(),
        }
    }
}

/// git, cargo (as the repo's pinned toolchain sees it) and dxc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolReport {
    pub git: ToolStatus,
    pub cargo: ToolStatus,
    pub dxc: ToolStatus,
}

impl ToolReport {
    /// The tools that are missing, as `name: why`.
    pub fn missing(&self) -> Vec<String> {
        let mut missing = Vec::new();
        for (name, tool) in [
            ("git", &self.git),
            ("cargo", &self.cargo),
            ("dxc", &self.dxc),
        ] {
            if let ToolStatus::Missing(why) = tool {
                missing.push(format!("{name}: {why}"));
            }
        }
        missing
    }
}

/// The compiler larp's build.rs uses: the one `DXC` names; else the newest
/// `<kits>\*\x64\dxc.exe` (sorted by path, last wins, as build.rs does);
/// else `dxc.exe` in one of `path_dirs`. `None` when there is none (a `DXC`
/// that names a file that is not there is `None` too: the build would fail).
pub fn find_dxc(env_dxc: Option<&OsStr>, kits: &Path, path_dirs: &[PathBuf]) -> Option<PathBuf> {
    if let Some(named) = env_dxc.filter(|value| !value.is_empty()) {
        let named = PathBuf::from(named);
        return named.is_file().then_some(named);
    }
    let mut found: Vec<PathBuf> = std::fs::read_dir(kits)
        .into_iter()
        .flatten()
        .flatten()
        .map(|version| version.path().join("x64").join("dxc.exe"))
        .filter(|exe| exe.is_file())
        .collect();
    found.sort();
    if let Some(newest) = found.pop() {
        return Some(newest);
    }
    path_dirs
        .iter()
        .map(|dir| dir.join("dxc.exe"))
        .find(|exe| exe.is_file())
}

/// The Windows Kits folder build.rs looks in.
pub const WINDOWS_KITS_BIN: &str = r"C:\Program Files (x86)\Windows Kits\10\bin";

fn version_line(repo: &Path, program: &str) -> ToolStatus {
    match capture(
        command(program, &["--version"], repo),
        Duration::from_secs(30),
    ) {
        Ok(out) if out.success() => {
            let line = out.stdout.lines().next().unwrap_or("").trim().to_string();
            ToolStatus::Found(if line.is_empty() {
                program.to_string()
            } else {
                line
            })
        }
        Ok(out) => {
            let why = out
                .stderr
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .trim();
            ToolStatus::Missing(if why.is_empty() {
                format!(
                    "{program} --version failed ({})",
                    out.code.map_or("no code".into(), |c| c.to_string())
                )
            } else {
                why.to_string()
            })
        }
        Err(error) => ToolStatus::Missing(error),
    }
}

/// Checks the tools: `git --version` and `cargo --version` run in the repo
/// (so its `rust-toolchain.toml` applies: a pinned toolchain that is not
/// installed shows up here, and nothing is downloaded), and dxc by
/// [`find_dxc`] with the real environment.
pub fn check_tools(repo: &Path) -> ToolReport {
    let path_dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    let dxc = match find_dxc(
        std::env::var_os("DXC").as_deref(),
        Path::new(WINDOWS_KITS_BIN),
        &path_dirs,
    ) {
        Some(path) => ToolStatus::Found(path.display().to_string()),
        None => ToolStatus::Missing(
            "no dxc.exe (set DXC, or install the Windows SDK, or put dxc on PATH)".to_string(),
        ),
    };
    ToolReport {
        git: version_line(repo, "git"),
        cargo: version_line(repo, "cargo"),
        dxc,
    }
}

// ---------------------------------------------------------------------------
// Planning an update.

/// One command of an update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// What the log and the UI call it.
    pub label: String,
    pub program: String,
    pub args: Vec<String>,
    pub dir: PathBuf,
}

impl Step {
    fn new(label: &str, program: &str, args: &[&str], dir: &Path) -> Step {
        Step {
            label: label.to_string(),
            program: program.to_string(),
            args: args.iter().map(|a| a.to_string()).collect(),
            dir: dir.to_path_buf(),
        }
    }

    /// The command as typed.
    pub fn command_line(&self) -> String {
        std::iter::once(self.program.as_str())
            .chain(self.args.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Why an update will not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// larp.exe of this clone is running.
    LarpRunning,
    /// The clone has no upstream branch.
    NoUpstream,
    /// The clone has local changes (the first few paths).
    Dirty(Vec<String>),
    /// The clone has commits upstream does not (a pull would have to merge).
    Ahead(usize),
    /// A tool is missing (`name: why`).
    ToolsMissing(Vec<String>),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::LarpRunning => write!(f, "larp is running; close the game first"),
            Refusal::NoUpstream => write!(f, "larp's branch has no upstream to update from"),
            Refusal::Dirty(paths) => {
                let shown: Vec<&str> = paths.iter().take(5).map(String::as_str).collect();
                let more = paths.len().saturating_sub(shown.len());
                write!(
                    f,
                    "larp's folder has local changes: {}{}",
                    shown.join(", "),
                    if more > 0 {
                        format!(" and {more} more")
                    } else {
                        String::new()
                    }
                )
            }
            Refusal::Ahead(count) => write!(
                f,
                "larp's folder has {count} local commit{} upstream does not; not merging them",
                if *count == 1 { "" } else { "s" }
            ),
            Refusal::ToolsMissing(tools) => write!(f, "missing tools — {}", tools.join("; ")),
        }
    }
}

/// What an update would do, or why not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    Refused(Refusal),
    Steps(Vec<Step>),
}

/// Plans an update of the clone from what is known: its `state`, the last
/// `status` of a check (how far behind and ahead), the `tools` found and
/// whether larp.exe `larp_running`. Refuses (in this order) while larp runs,
/// without an upstream, with local changes, with local commits, or with a
/// tool missing. Otherwise: `git pull --ff-only` (when behind), then
/// `cargo build --release --locked -p larp` in the clone, where its pinned
/// toolchain applies.
pub fn plan_update(
    repo: &Path,
    state: &RepoState,
    status: &UpdateStatus,
    tools: &ToolReport,
    larp_running: bool,
) -> Plan {
    if larp_running {
        return Plan::Refused(Refusal::LarpRunning);
    }
    if state.upstream.is_none() {
        return Plan::Refused(Refusal::NoUpstream);
    }
    if state.dirty {
        return Plan::Refused(Refusal::Dirty(state.changes.clone()));
    }
    if status.ahead > 0 {
        return Plan::Refused(Refusal::Ahead(status.ahead));
    }
    let missing = tools.missing();
    if !missing.is_empty() {
        return Plan::Refused(Refusal::ToolsMissing(missing));
    }
    let mut steps = Vec::new();
    if status.behind > 0 {
        steps.push(Step::new(
            "Update the source",
            "git",
            &["pull", "--ff-only"],
            repo,
        ));
    }
    steps.push(Step::new(
        "Build larp",
        "cargo",
        &["build", "--release", "--locked", "-p", "larp"],
        repo,
    ));
    Plan::Steps(steps)
}

/// Whether the repo's larp.exe is running: one of `images` (the running
/// `larp.exe` image paths) is this clone's build.
pub fn larp_running(repo: &Path, images: &[PathBuf]) -> bool {
    crate::settings::larp_ini::larp_busy(false, Some(&built_exe(repo)), images)
}

// ---------------------------------------------------------------------------
// Running an update.

/// What a finished update found when it looked at the result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verification {
    /// larp.exe was written after the update began.
    pub exe_newer: bool,
    /// When larp.exe was last written.
    pub exe_built: Option<SystemTime>,
    /// Runtime files that were there before and are gone now.
    pub missing_runtime: Vec<String>,
}

/// Where an update is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunState {
    /// Running step `step` of `total` (1-based).
    Running {
        step: usize,
        total: usize,
        label: String,
    },
    Succeeded(Verification),
    Failed {
        step: usize,
        label: String,
        code: Option<i32>,
        /// The last lines the step printed.
        tail: Vec<String>,
    },
    Cancelled,
}

impl RunState {
    pub fn finished(&self) -> bool {
        !matches!(self, RunState::Running { .. })
    }
}

/// The most lines kept for the UI to take.
const PENDING_CAP: usize = 10_000;
/// The last lines kept for a failure's message.
const TAIL_LINES: usize = 12;

struct Shared {
    state: Mutex<RunState>,
    /// Lines the UI has not taken yet.
    pending: Mutex<Vec<String>>,
    /// The latest lines.
    tail: Mutex<VecDeque<String>>,
    /// The step's process, while there is one.
    child: Mutex<Option<u32>>,
    cancel: AtomicBool,
    log: Mutex<Option<std::fs::File>>,
}

impl Shared {
    fn push(&self, line: String) {
        if let Ok(mut log) = self.log.lock()
            && let Some(file) = log.as_mut()
        {
            let _ = writeln!(file, "{line}");
        }
        if let Ok(mut tail) = self.tail.lock() {
            if tail.len() >= TAIL_LINES {
                tail.pop_front();
            }
            tail.push_back(line.clone());
        }
        if let Ok(mut pending) = self.pending.lock() {
            if pending.len() >= PENDING_CAP {
                pending.drain(..PENDING_CAP / 2);
            }
            pending.push(line);
        }
    }

    fn set(&self, state: RunState) {
        if let Ok(mut current) = self.state.lock() {
            *current = state;
        }
    }
}

/// A running (or finished) update. Dropping it does not stop the work: call
/// [`cancel`](UpdateRun::cancel).
pub struct UpdateRun {
    shared: Arc<Shared>,
    log_path: Option<PathBuf>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// `update-YYYYMMDD-HHMMSS.log`, local time.
pub fn update_log_name() -> String {
    // SAFETY: `GetLocalTime` only fills in and returns a `SYSTEMTIME`.
    let now = unsafe { GetLocalTime() };
    format!(
        "update-{:04}{:02}{:02}-{:02}{:02}{:02}.log",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond
    )
}

/// `setup-YYYYMMDD-HHMMSS.log`, local time (the log of `--setup-larp`).
pub fn setup_log_name() -> String {
    update_log_name().replacen("update-", "setup-", 1)
}

/// The folders of a package's `bin\` that a source build borrows.
pub const BORROWED_RUNTIME_DIRS: [&str; 3] = ["D3D12", "fsr", "dlss"];

/// The check line for a source build that lacks the runtime when there is no
/// installed package to borrow it from.
pub const RUNTIME_HINT: &str =
    "Install larp once from Setup (one click) to get D3D12, FSR and DLSS for source builds";

/// The `bin` folder of the package installed in `home`, when there is one
/// (it holds `larp.exe`).
pub fn package_bin(home: &Path) -> Option<PathBuf> {
    let bin = home.join("bin");
    bin.join("larp.exe").is_file().then_some(bin)
}

/// Copies the runtime folders ([`BORROWED_RUNTIME_DIRS`]) a source build
/// lacks from a package's `bin` into `release_dir` (`<clone>\target\release`):
/// only files that are not there, never over one that is. Returns the
/// relative paths copied.
pub fn copy_missing_runtime(
    package_bin: &Path,
    release_dir: &Path,
) -> std::io::Result<Vec<String>> {
    fn walk(
        root: &Path,
        dir: &Path,
        release_dir: &Path,
        copied: &mut Vec<String>,
    ) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let relative = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
            let target = release_dir.join(&relative);
            if entry.file_type()?.is_dir() {
                walk(root, &path, release_dir, copied)?;
            } else if !target.exists() {
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::copy(&path, &target)?;
                copied.push(relative.display().to_string());
            }
        }
        Ok(())
    }
    let mut copied = Vec::new();
    for name in BORROWED_RUNTIME_DIRS {
        let source = package_bin.join(name);
        if source.is_dir() {
            walk(package_bin, &source, release_dir, &mut copied)?;
        }
    }
    Ok(copied)
}

/// The runtime files of `repo`'s build that exist now.
fn runtime_present(repo: &Path) -> Vec<&'static str> {
    let release = repo.join("target").join("release");
    RUNTIME_FILES
        .iter()
        .copied()
        .filter(|name| release.join(name).exists())
        .collect()
}

/// Looks at the result of an update: whether larp.exe is newer than
/// `exe_before`, and which of the runtime files in `present_before` are gone.
pub fn verify(
    repo: &Path,
    exe_before: Option<SystemTime>,
    present_before: &[&'static str],
) -> Verification {
    let exe_built = std::fs::metadata(built_exe(repo))
        .and_then(|meta| meta.modified())
        .ok();
    let exe_newer = match (exe_built, exe_before) {
        (Some(now), Some(before)) => now > before,
        (Some(_), None) => true,
        _ => false,
    };
    let now = runtime_present(repo);
    Verification {
        exe_newer,
        exe_built,
        missing_runtime: present_before
            .iter()
            .filter(|name| !now.contains(name))
            .map(|name| name.to_string())
            .collect(),
    }
}

impl UpdateRun {
    /// Starts running `steps` one after the other on a background thread. The
    /// output is written to `<logs>\update-*.log` (when `logs` is given) and
    /// kept for [`take_new_lines`](Self::take_new_lines). A step that fails
    /// stops the run. `repo` is where larp.exe and its runtime files are
    /// looked at afterwards.
    pub fn start(repo: &Path, steps: Vec<Step>, logs: Option<&Path>) -> UpdateRun {
        UpdateRun::start_with_runtime(repo, steps, logs, None)
    }

    /// [`start`](Self::start) that, once the steps have worked, copies what a
    /// source build lacks of larp's runtime (D3D12, FSR, DLSS) from the
    /// `bin` folder of an installed package ([`copy_missing_runtime`]), before
    /// the result is looked at.
    pub fn start_with_runtime(
        repo: &Path,
        steps: Vec<Step>,
        logs: Option<&Path>,
        runtime_source: Option<PathBuf>,
    ) -> UpdateRun {
        let mut log_path = None;
        let mut log_file = None;
        if let Some(dir) = logs
            && std::fs::create_dir_all(dir).is_ok()
        {
            let path = dir.join(update_log_name());
            if let Ok(file) = std::fs::File::create(&path) {
                log_path = Some(path);
                log_file = Some(file);
            }
        }
        let total = steps.len();
        let shared = Arc::new(Shared {
            state: Mutex::new(RunState::Running {
                step: 1,
                total,
                label: steps.first().map(|s| s.label.clone()).unwrap_or_default(),
            }),
            pending: Mutex::new(Vec::new()),
            tail: Mutex::new(VecDeque::new()),
            child: Mutex::new(None),
            cancel: AtomicBool::new(false),
            log: Mutex::new(log_file),
        });
        let exe_before = std::fs::metadata(built_exe(repo))
            .and_then(|meta| meta.modified())
            .ok();
        let present_before = runtime_present(repo);
        let repo = repo.to_path_buf();
        let worker = Arc::clone(&shared);
        let thread = std::thread::spawn(move || {
            run_steps(
                &worker,
                &repo,
                &steps,
                exe_before,
                &present_before,
                runtime_source.as_deref(),
            );
        });
        UpdateRun {
            shared,
            log_path,
            thread: Some(thread),
        }
    }

    /// Where the run is.
    pub fn state(&self) -> RunState {
        self.shared
            .state
            .lock()
            .map(|state| state.clone())
            .unwrap_or(RunState::Cancelled)
    }

    /// The lines printed since the last call, oldest first.
    pub fn take_new_lines(&self) -> Vec<String> {
        self.shared
            .pending
            .lock()
            .map(|mut pending| std::mem::take(&mut *pending))
            .unwrap_or_default()
    }

    /// The latest lines (at most a dozen), oldest first.
    pub fn tail(&self) -> Vec<String> {
        self.shared
            .tail
            .lock()
            .map(|tail| tail.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// The log file, when one could be made.
    pub fn log_path(&self) -> Option<&Path> {
        self.log_path.as_deref()
    }

    /// Stops the run: the current step's process and everything it started
    /// are killed (`taskkill /T`), and no later step begins.
    pub fn cancel(&self) {
        self.shared.cancel.store(true, Ordering::SeqCst);
        if let Ok(child) = self.shared.child.lock()
            && let Some(pid) = *child
        {
            kill_tree(pid);
        }
    }

    /// Waits for the run to end (up to `timeout`); whether it has.
    pub fn wait(&mut self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while !self.state().finished() {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        true
    }
}

/// Reads a stream's lines into the shared log.
fn pump<R: Read + Send + 'static>(shared: &Arc<Shared>, stream: R) -> std::thread::JoinHandle<()> {
    let shared = Arc::clone(shared);
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        let mut bytes = Vec::new();
        loop {
            bytes.clear();
            match reader.read_until(b'\n', &mut bytes) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let line = String::from_utf8_lossy(&bytes);
                    shared.push(line.trim_end_matches(['\r', '\n']).to_string());
                }
            }
        }
    })
}

fn run_steps(
    shared: &Arc<Shared>,
    repo: &Path,
    steps: &[Step],
    exe_before: Option<SystemTime>,
    present_before: &[&'static str],
    runtime_source: Option<&Path>,
) {
    let total = steps.len();
    for (index, step) in steps.iter().enumerate() {
        let number = index + 1;
        if shared.cancel.load(Ordering::SeqCst) {
            shared.set(RunState::Cancelled);
            return;
        }
        shared.set(RunState::Running {
            step: number,
            total,
            label: step.label.clone(),
        });
        shared.push(format!(
            "== step {number}/{total}: {} ({} in {})",
            step.label,
            step.command_line(),
            step.dir.display()
        ));
        let args: Vec<&str> = step.args.iter().map(String::as_str).collect();
        let mut process = command(&step.program, &args, &step.dir);
        process.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = match process.spawn() {
            Ok(child) => child,
            Err(error) => {
                let message = format!("could not start {}: {error}", step.program);
                shared.push(message.clone());
                shared.set(RunState::Failed {
                    step: number,
                    label: step.label.clone(),
                    code: None,
                    tail: vec![message],
                });
                return;
            }
        };
        if let Ok(mut slot) = shared.child.lock() {
            *slot = Some(child.id());
        }
        let readers: Vec<_> = [
            child.stdout.take().map(|s| pump(shared, s)),
            child.stderr.take().map(|s| pump(shared, s)),
        ]
        .into_iter()
        .flatten()
        .collect();
        // A cancel that came before the pid was published.
        if shared.cancel.load(Ordering::SeqCst) {
            kill_tree(child.id());
        }
        let status = child.wait();
        if let Ok(mut slot) = shared.child.lock() {
            *slot = None;
        }
        for reader in readers {
            let _ = reader.join();
        }
        if shared.cancel.load(Ordering::SeqCst) {
            shared.push("== cancelled".to_string());
            shared.set(RunState::Cancelled);
            return;
        }
        let code = status.ok().and_then(|status| status.code());
        if code != Some(0) {
            let tail = shared
                .tail
                .lock()
                .map(|tail| tail.iter().cloned().collect())
                .unwrap_or_default();
            shared.push(format!(
                "== step {number}/{total} failed ({})",
                code.map_or("no exit code".to_string(), |c| format!("exit {c}"))
            ));
            shared.set(RunState::Failed {
                step: number,
                label: step.label.clone(),
                code,
                tail,
            });
            return;
        }
    }
    if let Some(source) = runtime_source {
        match copy_missing_runtime(source, &repo.join("target").join("release")) {
            Ok(copied) if copied.is_empty() => {}
            Ok(copied) => shared.push(format!(
                "== copied {} runtime files from the installed package ({})",
                copied.len(),
                source.display()
            )),
            Err(error) => shared.push(format!(
                "== WARNING: could not copy larp's runtime from the installed package: {error}"
            )),
        }
    }
    let verification = verify(repo, exe_before, present_before);
    for name in &verification.missing_runtime {
        shared.push(format!(
            "== WARNING: {name} beside larp.exe is gone after the update"
        ));
    }
    shared.push("== done".to_string());
    shared.set(RunState::Succeeded(verification));
}

// ---------------------------------------------------------------------------
// The automatic check's bookkeeping.

/// Whether an automatic check is due: never checked, the clock went back, or
/// `interval` has passed since `last` (unix seconds; `now` likewise).
pub fn due(now: u64, last: Option<u64>, interval: Duration) -> bool {
    match last {
        None => true,
        Some(last) if now < last => true,
        Some(last) => now - last >= interval.as_secs(),
    }
}

/// How long ago, for a label: `just now`, `5 min ago`, `3 h ago`, `2 d ago`.
pub fn ago_text(secs: u64) -> String {
    if secs < 90 {
        "just now".to_string()
    } else if secs < 90 * 60 {
        format!("{} min ago", secs / 60)
    } else if secs < 36 * 3600 {
        format!("{} h ago", secs / 3600)
    } else {
        format!("{} d ago", secs / 86_400)
    }
}

/// Now as unix seconds.
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    // -- helpers ----------------------------------------------------------

    fn git_available() -> bool {
        Command::new("git")
            .arg("--version")
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .is_ok_and(|out| out.status.success())
    }

    /// Skips a test (by returning) when there is no git.
    macro_rules! need_git {
        () => {
            if !git_available() {
                eprintln!("skipped: git is not installed");
                return;
            }
        };
    }

    /// Runs git with a fixed identity and no signing, without touching any
    /// config; panics on failure.
    fn g(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@localhost",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "tag.gpgsign=false",
                "-c",
                "protocol.file.allow=always",
            ])
            .args(args)
            .current_dir(dir)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?} in {dir:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn commit(dir: &Path, file: &str, text: &str, message: &str) {
        std::fs::write(dir.join(file), text).expect("a file");
        g(dir, &["add", "."]);
        g(dir, &["commit", "-q", "-m", message]);
    }

    /// A bare upstream with `main` and a tag `v1.0.0`, a clone of it (the
    /// user's) tracking `origin/main`, and a second clone to push from.
    struct Repos {
        _root: tempfile::TempDir,
        user: PathBuf,
        pusher: PathBuf,
    }

    fn repos() -> Repos {
        let root = tempfile::tempdir().expect("a temp dir");
        let bare = root.path().join("up.git");
        let seed = root.path().join("seed");
        std::fs::create_dir_all(&bare).expect("bare dir");
        std::fs::create_dir_all(&seed).expect("seed dir");
        g(&bare, &["init", "-q", "--bare", "-b", "main"]);
        g(&seed, &["init", "-q", "-b", "main"]);
        g(
            &seed,
            &["remote", "add", "origin", bare.to_str().expect("utf-8")],
        );
        std::fs::write(seed.join(ROOT_MARKER), "marker").expect("the marker");
        commit(&seed, "a.txt", "one", "first");
        g(&seed, &["tag", "v1.0.0"]);
        g(&seed, &["push", "-q", "origin", "main", "--tags"]);
        let user = root.path().join("user");
        let pusher = root.path().join("pusher");
        g(
            root.path(),
            &["clone", "-q", bare.to_str().expect("utf-8"), "user"],
        );
        g(
            root.path(),
            &["clone", "-q", bare.to_str().expect("utf-8"), "pusher"],
        );
        Repos {
            _root: root,
            user,
            pusher,
        }
    }

    /// Every tool found, for plans.
    fn tools_ok() -> ToolReport {
        ToolReport {
            git: ToolStatus::Found("git version 2".into()),
            cargo: ToolStatus::Found("cargo 1.98.1".into()),
            dxc: ToolStatus::Found("dxc.exe".into()),
        }
    }

    fn status_of(behind: usize, ahead: usize) -> UpdateStatus {
        UpdateStatus {
            checked_at: SystemTime::now(),
            behind,
            ahead,
            commits: Vec::new(),
            new_tags: Vec::new(),
            error: None,
            warning: None,
        }
    }

    fn state_of(upstream: Option<&str>, changes: &[&str]) -> RepoState {
        RepoState {
            branch: Some("main".into()),
            head: "abc1234".into(),
            head_subject: "subject".into(),
            head_tag: Some("v1.0.0".into()),
            upstream: upstream.map(str::to_string),
            dirty: !changes.is_empty(),
            changes: changes.iter().map(|c| c.to_string()).collect(),
            exe_built: None,
        }
    }

    // -- locating ---------------------------------------------------------

    /// A folder that looks like larp's clone (no real git needed).
    fn fake_repo(dir: &Path) {
        std::fs::create_dir_all(dir.join(".git")).expect("a .git");
        std::fs::write(dir.join(ROOT_MARKER), "").expect("a marker");
    }

    #[test]
    fn the_repo_is_the_chosen_folder_then_above_larp_exe_then_the_default() {
        let root = tempfile::tempdir().expect("a temp dir");
        let chosen = root.path().join("chosen");
        let built = root.path().join("built");
        let default = root.path().join("default");
        for dir in [&chosen, &built, &default] {
            fake_repo(dir);
        }
        let exe = built.join("target").join("release").join("larp.exe");
        std::fs::create_dir_all(exe.parent().expect("a dir")).expect("dirs");
        std::fs::write(&exe, b"MZ").expect("an exe");
        // The chosen folder wins.
        assert_eq!(
            locate_repo(Some(&chosen), Some(&exe), &default),
            Some(chosen.clone())
        );
        // A chosen folder that is not a larp repo is skipped: the exe's.
        let plain = root.path().join("plain");
        std::fs::create_dir_all(&plain).expect("a plain dir");
        assert_eq!(
            locate_repo(Some(&plain), Some(&exe), &default),
            Some(built.clone())
        );
        // No exe: the default.
        assert_eq!(locate_repo(None, None, &default), Some(default.clone()));
        // An exe outside any larp repo: the default.
        let stray = root.path().join("stray").join("larp.exe");
        std::fs::create_dir_all(stray.parent().expect("a dir")).expect("dirs");
        std::fs::write(&stray, b"MZ").expect("an exe");
        assert_eq!(locate_repo(None, Some(&stray), &default), Some(default));
        // Nothing valid at all.
        assert_eq!(
            locate_repo(Some(&plain), Some(&stray), &root.path().join("none")),
            None
        );
        // A marker alone, or a .git alone, is not a repo.
        let marker_only = root.path().join("marker-only");
        std::fs::create_dir_all(&marker_only).expect("dir");
        std::fs::write(marker_only.join(ROOT_MARKER), "").expect("marker");
        assert!(!is_larp_repo(&marker_only));
        let git_only = root.path().join("git-only");
        std::fs::create_dir_all(git_only.join(".git")).expect("dir");
        assert!(!is_larp_repo(&git_only));
        assert!(is_larp_repo(&chosen));
        // A worktree's `.git` is a file.
        let worktree = root.path().join("worktree");
        std::fs::create_dir_all(&worktree).expect("dir");
        std::fs::write(worktree.join(".git"), "gitdir: elsewhere").expect("file");
        std::fs::write(worktree.join(ROOT_MARKER), "").expect("marker");
        assert!(is_larp_repo(&worktree));
    }

    // -- parsing ----------------------------------------------------------

    #[test]
    fn git_output_parses_into_structs() {
        assert_eq!(
            parse_status(" M src/a.rs\n?? new file.txt\nR  old.rs -> new.rs\nA  \"quoted.rs\"\n"),
            ["src/a.rs", "new file.txt", "new.rs", "quoted.rs"]
        );
        assert!(parse_status("").is_empty());
        assert_eq!(
            parse_commits("abc1234\tFix the thing\nbeef567\tAdd: a\ttab in it\n\nbad line\n"),
            [
                Commit {
                    hash: "abc1234".into(),
                    subject: "Fix the thing".into()
                },
                Commit {
                    hash: "beef567".into(),
                    subject: "Add: a\ttab in it".into()
                }
            ]
        );
        assert_eq!(parse_left_right("1\t3"), Some((1, 3)));
        assert_eq!(parse_left_right("0\t0\n"), Some((0, 0)));
        assert_eq!(parse_left_right("12 5"), Some((12, 5)));
        assert_eq!(parse_left_right(""), None);
        assert_eq!(parse_left_right("1"), None);
        assert_eq!(parse_left_right("a\tb"), None);
        assert_eq!(parse_left_right("1\t2\t3"), None);
        assert_eq!(parse_tags("v2\n\n v1 \n"), ["v2", "v1"]);
        let upstream: Vec<String> = ["v3", "v2", "v1"].map(String::from).to_vec();
        let head: Vec<String> = ["v1"].map(String::from).to_vec();
        assert_eq!(new_tags(&upstream, &head), ["v3", "v2"]);
        assert!(new_tags(&head, &upstream).is_empty());
    }

    /// git's own words for a fetch that moved branches and new tags but
    /// refused one moved tag (as the real upstream of larp did).
    const CLOBBER: &str = "From https://github.com/gamingwithhomie/larp
   88f6950..f0d4e50  amd-test   -> origin/amd-test
 ! [rejected]        v1.0.11    -> v1.0.11  (would clobber existing tag)
 * [new tag]         v1.1.0     -> v1.1.0
";

    #[test]
    fn a_fetch_that_only_refused_moved_tags_is_not_a_failure() {
        assert_eq!(tag_clobbers(CLOBBER), Some(vec!["v1.0.11".to_string()]));
        let two = format!(
            "{CLOBBER} ! [rejected]        v2 -> v2  (would clobber existing tag)
"
        );
        assert_eq!(
            tag_clobbers(&two),
            Some(vec!["v1.0.11".to_string(), "v2".to_string()])
        );
        assert_eq!(
            tag_clobbers(&format!(
                "{CLOBBER}error: some local refs could not be updated; try running
"
            )),
            Some(vec!["v1.0.11".to_string()])
        );
        // Any other rejection or error is a real failure.
        assert_eq!(
            tag_clobbers(
                " ! [rejected]  main -> main (non-fast-forward)
"
            ),
            None
        );
        assert_eq!(
            tag_clobbers(&format!(
                "{CLOBBER}fatal: unable to access 'https://x/': Could not resolve host
"
            )),
            None
        );
        assert_eq!(
            tag_clobbers(&format!(
                "{CLOBBER}error: cannot lock ref 'refs/x'
"
            )),
            None
        );
        // Nothing rejected: not this case.
        assert_eq!(
            tag_clobbers(
                "fatal: no remote
"
            ),
            None
        );
        assert_eq!(tag_clobbers(""), None);
    }

    #[test]
    fn the_auto_check_is_due_after_six_hours() {
        let six = AUTO_CHECK_INTERVAL;
        assert_eq!(six, Duration::from_secs(21_600));
        assert!(due(1_000, None, six), "never checked");
        assert!(!due(1_000, Some(1_000), six));
        assert!(!due(1_000 + 21_599, Some(1_000), six));
        assert!(due(1_000 + 21_600, Some(1_000), six));
        assert!(due(1_000 + 100_000, Some(1_000), six));
        assert!(due(500, Some(1_000), six), "the clock went back");
        assert!(unix_now() > 1_700_000_000);
    }

    // -- dxc --------------------------------------------------------------

    #[test]
    fn dxc_is_the_env_the_newest_kit_or_on_the_path() {
        let root = tempfile::tempdir().expect("a temp dir");
        let kits = root.path().join("kits");
        let touch = |path: &Path| {
            std::fs::create_dir_all(path.parent().expect("a dir")).expect("dirs");
            std::fs::write(path, b"MZ").expect("a file");
        };
        // Two kits with dxc and one without: the newest by path wins.
        touch(&kits.join("10.0.19041.0").join("x64").join("dxc.exe"));
        touch(&kits.join("10.0.26100.0").join("x64").join("dxc.exe"));
        std::fs::create_dir_all(kits.join("10.0.30000.0").join("x64")).expect("no dxc here");
        let newest = kits.join("10.0.26100.0").join("x64").join("dxc.exe");
        assert_eq!(find_dxc(None, &kits, &[]), Some(newest.clone()));
        // The named one wins over the kits; blank counts as not set.
        let named = root.path().join("mine").join("dxc.exe");
        touch(&named);
        assert_eq!(
            find_dxc(Some(named.as_os_str()), &kits, &[]),
            Some(named.clone())
        );
        assert_eq!(find_dxc(Some(OsStr::new("")), &kits, &[]), Some(newest));
        // A named one that is not there: none (the build would fail).
        assert_eq!(
            find_dxc(Some(root.path().join("gone.exe").as_os_str()), &kits, &[]),
            None
        );
        // No kits: the path, else none.
        let path_dir = root.path().join("bin");
        touch(&path_dir.join("dxc.exe"));
        let no_kits = root.path().join("no-kits");
        assert_eq!(
            find_dxc(
                None,
                &no_kits,
                &[root.path().join("empty"), path_dir.clone()]
            ),
            Some(path_dir.join("dxc.exe"))
        );
        assert_eq!(find_dxc(None, &no_kits, &[]), None);
    }

    #[test]
    fn the_tool_report_lists_what_is_missing() {
        assert!(tools_ok().missing().is_empty());
        let report = ToolReport {
            git: ToolStatus::Found("git version 2.53".into()),
            cargo: ToolStatus::Missing("toolchain '1.98.1' is not installed".into()),
            dxc: ToolStatus::Missing("no dxc.exe".into()),
        };
        assert_eq!(
            report.missing(),
            [
                "cargo: toolchain '1.98.1' is not installed",
                "dxc: no dxc.exe"
            ]
        );
        assert_eq!(report.cargo.text(), "missing");
        assert_eq!(report.git.text(), "git version 2.53");
        assert!(report.git.found() && !report.cargo.found());
    }

    // -- planning ---------------------------------------------------------

    #[test]
    fn a_plan_pulls_when_behind_then_builds() {
        let repo = PathBuf::from(r"D:\larp");
        let state = state_of(Some("origin/amd-test"), &[]);
        let Plan::Steps(steps) = plan_update(&repo, &state, &status_of(2, 0), &tools_ok(), false)
        else {
            panic!("a plan");
        };
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].command_line(), "git pull --ff-only");
        assert_eq!(
            steps[1].command_line(),
            "cargo build --release --locked -p larp"
        );
        assert!(steps.iter().all(|s| s.dir == repo));
        // Not behind: only the build.
        let Plan::Steps(steps) = plan_update(&repo, &state, &status_of(0, 0), &tools_ok(), false)
        else {
            panic!("a plan");
        };
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].program, "cargo");
    }

    #[test]
    fn a_plan_is_refused_with_a_clear_reason() {
        let repo = PathBuf::from(r"D:\larp");
        let clean = state_of(Some("origin/amd-test"), &[]);
        let refused = |state: &RepoState, status: &UpdateStatus, tools: &ToolReport, running| {
            match plan_update(&repo, state, status, tools, running) {
                Plan::Refused(refusal) => refusal,
                Plan::Steps(steps) => panic!("a plan: {steps:?}"),
            }
        };
        // larp running comes first.
        let dirty = state_of(Some("origin/amd-test"), &["a.rs"]);
        assert_eq!(
            refused(&dirty, &status_of(1, 1), &tools_ok(), true),
            Refusal::LarpRunning
        );
        assert_eq!(
            Refusal::LarpRunning.to_string(),
            "larp is running; close the game first"
        );
        // No upstream.
        assert_eq!(
            refused(&state_of(None, &[]), &status_of(0, 0), &tools_ok(), false),
            Refusal::NoUpstream
        );
        // Dirty: the paths in the message, a long list shortened.
        let many: Vec<String> = (0..8).map(|i| format!("f{i}.rs")).collect();
        let many_refs: Vec<&str> = many.iter().map(String::as_str).collect();
        let long = state_of(Some("origin/x"), &many_refs);
        let refusal = refused(&long, &status_of(1, 0), &tools_ok(), false);
        assert_eq!(refusal, Refusal::Dirty(many.clone()));
        assert_eq!(
            refusal.to_string(),
            "larp's folder has local changes: f0.rs, f1.rs, f2.rs, f3.rs, f4.rs and 3 more"
        );
        assert_eq!(
            refused(&dirty, &status_of(1, 0), &tools_ok(), false).to_string(),
            "larp's folder has local changes: a.rs"
        );
        // Ahead: local commits are never merged.
        let refusal = refused(&clean, &status_of(3, 2), &tools_ok(), false);
        assert_eq!(refusal, Refusal::Ahead(2));
        assert_eq!(
            refusal.to_string(),
            "larp's folder has 2 local commits upstream does not; not merging them"
        );
        assert!(
            Refusal::Ahead(1)
                .to_string()
                .contains("1 local commit upstream")
        );
        // A missing tool.
        let tools = ToolReport {
            dxc: ToolStatus::Missing("no dxc.exe".into()),
            ..tools_ok()
        };
        let refusal = refused(&clean, &status_of(1, 0), &tools, false);
        assert_eq!(
            refusal,
            Refusal::ToolsMissing(vec!["dxc: no dxc.exe".into()])
        );
        assert_eq!(refusal.to_string(), "missing tools — dxc: no dxc.exe");
    }

    #[test]
    fn larp_running_means_this_clones_build() {
        let repo = PathBuf::from(r"D:\larp");
        let own = built_exe(&repo);
        assert_eq!(own, PathBuf::from(r"D:\larp\target\release\larp.exe"));
        assert!(larp_running(&repo, std::slice::from_ref(&own)));
        assert!(larp_running(
            &repo,
            &[PathBuf::from(r"d:\LARP\target\release\LARP.exe")]
        ));
        assert!(!larp_running(&repo, &[PathBuf::from(r"D:\other\larp.exe")]));
        assert!(!larp_running(&repo, &[]));
    }

    // -- real git ---------------------------------------------------------

    #[test]
    fn state_reads_branch_head_tag_upstream_and_dirt() {
        need_git!();
        let repos = repos();
        let state = repo_state(&repos.user).expect("a state");
        assert_eq!(state.branch.as_deref(), Some("main"));
        assert_eq!(state.head_subject, "first");
        assert_eq!(state.head_tag.as_deref(), Some("v1.0.0"));
        assert_eq!(state.upstream.as_deref(), Some("origin/main"));
        assert!(!state.dirty && state.changes.is_empty());
        assert!(!state.head.is_empty() && state.head.len() <= 12);
        assert_eq!(state.exe_built, None);
        // A commit after the tag: the nearest tag is still found.
        commit(&repos.user, "b.txt", "two", "second");
        let state = repo_state(&repos.user).expect("a state");
        assert_eq!(state.head_tag.as_deref(), Some("v1.0.0"));
        assert_eq!(state.head_subject, "second");
        // Untracked and modified files make it dirty.
        std::fs::write(repos.user.join("c.txt"), "new").expect("a file");
        std::fs::write(repos.user.join("a.txt"), "changed").expect("a file");
        let state = repo_state(&repos.user).expect("a state");
        assert!(state.dirty);
        let mut changes = state.changes.clone();
        changes.sort();
        assert_eq!(changes, ["a.txt", "c.txt"]);
        // A built exe shows its time.
        let exe = built_exe(&repos.user);
        std::fs::create_dir_all(exe.parent().expect("a dir")).expect("dirs");
        std::fs::write(&exe, b"MZ").expect("an exe");
        assert!(
            repo_state(&repos.user)
                .expect("a state")
                .exe_built
                .is_some()
        );
        // A branch with no upstream.
        g(&repos.user, &["checkout", "-q", "-b", "lonely"]);
        let state = repo_state(&repos.user).expect("a state");
        assert_eq!(state.branch.as_deref(), Some("lonely"));
        assert_eq!(state.upstream, None);
        // Not a repo at all.
        let plain = tempfile::tempdir().expect("a temp dir");
        assert!(repo_state(plain.path()).is_err());
    }

    /// The tree and HEAD as they are: what a check must not change.
    fn snapshot(repo: &Path) -> (String, String, String) {
        (
            g(repo, &["rev-parse", "HEAD"]),
            g(repo, &["status", "--porcelain"]),
            std::fs::read_to_string(repo.join("a.txt")).expect("a.txt"),
        )
    }

    #[test]
    fn check_counts_what_upstream_has_and_leaves_the_tree_alone() {
        need_git!();
        let repos = repos();
        // Up to date first.
        let before = snapshot(&repos.user);
        let status = check(&repos.user);
        assert_eq!(status.error, None);
        assert_eq!((status.behind, status.ahead), (0, 0));
        assert!(status.commits.is_empty() && status.new_tags.is_empty());
        // Two commits and a new tag upstream.
        commit(&repos.pusher, "b.txt", "two", "second commit");
        commit(&repos.pusher, "c.txt", "three", "third commit");
        g(&repos.pusher, &["tag", "v1.1.0"]);
        g(&repos.pusher, &["push", "-q", "origin", "main", "--tags"]);
        let status = check(&repos.user);
        assert_eq!(status.error, None, "{status:?}");
        assert_eq!((status.behind, status.ahead), (2, 0));
        let subjects: Vec<&str> = status.commits.iter().map(|c| c.subject.as_str()).collect();
        assert_eq!(subjects, ["third commit", "second commit"], "newest first");
        assert!(status.commits.iter().all(|c| !c.hash.is_empty()));
        assert_eq!(status.new_tags, ["v1.1.0"]);
        // The working tree and HEAD did not move.
        assert_eq!(snapshot(&repos.user), before);
        assert!(!repos.user.join("b.txt").exists());
        // A local commit as well: ahead and behind.
        commit(&repos.user, "local.txt", "mine", "local work");
        let status = check(&repos.user);
        assert_eq!((status.behind, status.ahead), (2, 1));
        // Tags: newest first.
        commit(&repos.pusher, "d.txt", "four", "fourth commit");
        g(&repos.pusher, &["tag", "v1.2.0"]);
        g(&repos.pusher, &["push", "-q", "origin", "main", "--tags"]);
        let status = check(&repos.user);
        assert_eq!(status.new_tags, ["v1.2.0", "v1.1.0"]);
        assert_eq!(status.behind, 3);
    }

    #[test]
    fn check_local_reads_the_refs_without_fetching() {
        need_git!();
        let repos = repos();
        commit(&repos.pusher, "b.txt", "two", "second");
        g(&repos.pusher, &["tag", "v1.1.0"]);
        g(&repos.pusher, &["push", "-q", "origin", "main", "--tags"]);
        // Not fetched yet: the clone's refs know nothing of it.
        let local = check_local(&repos.user);
        assert_eq!(local.error, None);
        assert_eq!((local.behind, local.ahead), (0, 0));
        // A real check fetches; afterwards the local read agrees with it
        // (and needs no network).
        let fetched = check(&repos.user);
        assert_eq!(fetched.behind, 1);
        g(
            &repos.user,
            &["remote", "set-url", "origin", r"C:\no\such\remote.git"],
        );
        let local = check_local(&repos.user);
        assert_eq!(local.error, None, "{local:?}");
        assert_eq!((local.behind, local.ahead), (1, 0));
        assert_eq!(local.new_tags, ["v1.1.0"]);
        assert_eq!(local.commits.len(), 1);
        // After a fast-forward the local read says up to date.
        g(&repos.user, &["merge", "-q", "--ff-only", "origin/main"]);
        let local = check_local(&repos.user);
        assert_eq!((local.behind, local.ahead), (0, 0));
        assert!(local.commits.is_empty() && local.new_tags.is_empty());
        // No upstream: an error.
        g(&repos.user, &["checkout", "-q", "-b", "lonely"]);
        assert!(check_local(&repos.user).error.is_some());
    }

    #[test]
    fn ago_texts() {
        assert_eq!(ago_text(0), "just now");
        assert_eq!(ago_text(89), "just now");
        assert_eq!(ago_text(90), "1 min ago");
        assert_eq!(ago_text(3 * 60), "3 min ago");
        assert_eq!(ago_text(3 * 3600), "3 h ago");
        assert_eq!(ago_text(40 * 3600), "1 d ago");
        assert_eq!(ago_text(5 * 86_400), "5 d ago");
    }

    #[test]
    fn check_works_when_upstream_moved_a_tag_the_clone_has() {
        need_git!();
        let repos = repos();
        // Upstream moves v1.0.0 and adds a commit.
        commit(&repos.pusher, "b.txt", "two", "second");
        g(&repos.pusher, &["tag", "-f", "v1.0.0"]);
        g(&repos.pusher, &["tag", "v1.1.0"]);
        g(
            &repos.pusher,
            &["push", "-q", "-f", "origin", "main", "--tags"],
        );
        let tag_before = g(&repos.user, &["rev-parse", "v1.0.0"]);
        let status = check(&repos.user);
        assert_eq!(status.error, None, "{status:?}");
        assert_eq!(status.behind, 1);
        assert!(
            status
                .warning
                .as_deref()
                .is_some_and(|w| w.contains("v1.0.0") && w.contains("kept")),
            "{:?}",
            status.warning
        );
        assert!(
            status.new_tags.contains(&"v1.1.0".to_string()),
            "{:?}",
            status.new_tags
        );
        // The clone's own tag was not rewritten.
        assert_eq!(g(&repos.user, &["rev-parse", "v1.0.0"]), tag_before);
    }

    #[test]
    fn check_caps_the_commit_list_and_reports_failures() {
        need_git!();
        let repos = repos();
        for i in 0..(MAX_COMMITS + 5) {
            commit(
                &repos.pusher,
                "n.txt",
                &i.to_string(),
                &format!("commit {i}"),
            );
        }
        g(&repos.pusher, &["push", "-q", "origin", "main"]);
        let status = check(&repos.user);
        assert_eq!(status.behind, MAX_COMMITS + 5);
        assert_eq!(status.commits.len(), MAX_COMMITS);
        assert_eq!(
            status.commits[0].subject,
            format!("commit {}", MAX_COMMITS + 4)
        );
        // No upstream: an error, zero counts.
        g(&repos.user, &["checkout", "-q", "-b", "lonely"]);
        let status = check(&repos.user);
        assert!(
            status
                .error
                .as_deref()
                .is_some_and(|e| e.contains("no upstream"))
        );
        assert_eq!((status.behind, status.ahead), (0, 0));
        // A remote that is gone: the fetch fails, the error says so.
        g(&repos.user, &["checkout", "-q", "main"]);
        g(
            &repos.user,
            &["remote", "set-url", "origin", "C:\\no\\such\\remote.git"],
        );
        let status = check(&repos.user);
        assert!(
            status.error.as_deref().is_some_and(|e| e.contains("fetch")),
            "{status:?}"
        );
        // Not a repo.
        let plain = tempfile::tempdir().expect("a temp dir");
        assert!(check(plain.path()).error.is_some());
    }

    #[test]
    fn plans_refuse_a_dirty_tree_and_local_commits_and_pull_fast_forwards() {
        need_git!();
        let repos = repos();
        commit(&repos.pusher, "b.txt", "two", "second");
        g(&repos.pusher, &["push", "-q", "origin", "main"]);
        let tools = tools_ok();
        let plan = |repo: &Path| {
            let status = check(repo);
            assert_eq!(status.error, None, "{status:?}");
            let state = repo_state(repo).expect("a state");
            (
                status.clone(),
                plan_update(repo, &state, &status, &tools, false),
            )
        };
        // Dirty: refused, naming the file.
        std::fs::write(repos.user.join("scratch.txt"), "x").expect("a file");
        let (_, refused) = plan(&repos.user);
        assert_eq!(
            refused,
            Plan::Refused(Refusal::Dirty(vec!["scratch.txt".into()]))
        );
        std::fs::remove_file(repos.user.join("scratch.txt")).expect("removed");
        // Ahead (and behind): refused, and nothing was merged.
        commit(&repos.user, "mine.txt", "m", "my commit");
        let head_before = g(&repos.user, &["rev-parse", "HEAD"]);
        let (status, refused) = plan(&repos.user);
        assert_eq!((status.behind, status.ahead), (1, 1));
        assert_eq!(refused, Plan::Refused(Refusal::Ahead(1)));
        assert_eq!(g(&repos.user, &["rev-parse", "HEAD"]), head_before);
        // Drop the local commit: now a plain fast-forward.
        g(&repos.user, &["reset", "-q", "--hard", "origin/main~1"]);
        let (status, planned) = plan(&repos.user);
        assert_eq!((status.behind, status.ahead), (1, 0));
        let Plan::Steps(steps) = planned else {
            panic!("a plan");
        };
        // Run its pull step for real (the build step would need cargo).
        let mut run = UpdateRun::start(&repos.user, steps[..1].to_vec(), None);
        assert!(run.wait(Duration::from_secs(60)));
        assert!(
            matches!(run.state(), RunState::Succeeded(_)),
            "{:?}",
            run.state()
        );
        assert_eq!(
            g(&repos.user, &["rev-parse", "HEAD"]),
            g(&repos.user, &["rev-parse", "origin/main"])
        );
        assert!(repos.user.join("b.txt").exists(), "the tree followed");
        let status = check(&repos.user);
        assert_eq!((status.behind, status.ahead), (0, 0));
        // `--ff-only` refuses a diverged history instead of merging.
        commit(&repos.pusher, "c.txt", "three", "third");
        g(&repos.pusher, &["push", "-q", "origin", "main"]);
        commit(&repos.user, "x.txt", "x", "diverging");
        let head = g(&repos.user, &["rev-parse", "HEAD"]);
        let mut run = UpdateRun::start(&repos.user, steps[..1].to_vec(), None);
        assert!(run.wait(Duration::from_secs(60)));
        assert!(
            matches!(run.state(), RunState::Failed { step: 1, .. }),
            "{:?}",
            run.state()
        );
        assert_eq!(
            g(&repos.user, &["rev-parse", "HEAD"]),
            head,
            "nothing merged"
        );
    }

    // -- the runner -------------------------------------------------------

    fn cmd_step(label: &str, script: &str, dir: &Path) -> Step {
        Step {
            label: label.into(),
            program: "cmd".into(),
            args: vec!["/C".into(), script.into()],
            dir: dir.to_path_buf(),
        }
    }

    fn wait_finished(run: &mut UpdateRun) {
        assert!(run.wait(Duration::from_secs(60)), "the run did not finish");
    }

    #[test]
    fn the_runner_streams_lines_and_succeeds() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let logs = dir.path().join("logs");
        let steps = vec![
            cmd_step("First", "echo hello from one", dir.path()),
            cmd_step("Second", "echo to stdout & echo to stderr 1>&2", dir.path()),
        ];
        let mut run = UpdateRun::start(dir.path(), steps, Some(&logs));
        wait_finished(&mut run);
        let RunState::Succeeded(verification) = run.state() else {
            panic!("{:?}", run.state());
        };
        // No larp.exe in the fake repo: nothing newer, nothing missing.
        assert!(!verification.exe_newer);
        assert!(verification.missing_runtime.is_empty());
        let lines = run.take_new_lines();
        let text = lines.join("\n");
        assert!(text.contains("== step 1/2: First"), "{text}");
        assert!(text.contains("hello from one"), "{text}");
        assert!(text.contains("== step 2/2: Second"), "{text}");
        assert!(
            text.contains("to stdout") && text.contains("to stderr"),
            "{text}"
        );
        assert!(text.ends_with("== done"), "{text}");
        // The lines are taken once.
        assert!(run.take_new_lines().is_empty());
        // The log file has the same lines, and is named update-*.log.
        let log = run.log_path().expect("a log").to_path_buf();
        let name = log
            .file_name()
            .expect("a name")
            .to_string_lossy()
            .into_owned();
        assert!(
            name.starts_with("update-") && name.ends_with(".log"),
            "{name}"
        );
        assert_eq!(
            std::fs::read_to_string(&log).expect("read").trim_end(),
            text
        );
        // The tail keeps the latest lines.
        assert_eq!(run.tail().last().map(String::as_str), Some("== done"));
    }

    #[test]
    fn the_setup_log_is_named_like_the_update_log() {
        let name = setup_log_name();
        assert!(
            name.starts_with("setup-") && name.ends_with(".log"),
            "{name}"
        );
        assert_eq!(
            name.trim_start_matches("setup-").len(),
            update_log_name().trim_start_matches("update-").len()
        );
    }

    #[test]
    fn a_failing_step_stops_the_run_with_its_code_and_last_lines() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let steps = vec![
            cmd_step("Fine", "echo fine", dir.path()),
            cmd_step("Breaks", "echo about to fail & exit 3", dir.path()),
            cmd_step("Never", "echo never runs", dir.path()),
        ];
        let mut run = UpdateRun::start(dir.path(), steps, None);
        wait_finished(&mut run);
        let RunState::Failed {
            step,
            label,
            code,
            tail,
        } = run.state()
        else {
            panic!("{:?}", run.state());
        };
        assert_eq!((step, label.as_str(), code), (2, "Breaks", Some(3)));
        assert!(tail.iter().any(|l| l.contains("about to fail")), "{tail:?}");
        let text = run.take_new_lines().join("\n");
        assert!(!text.contains("never runs"), "{text}");
        assert!(text.contains("== step 2/3 failed (exit 3)"), "{text}");
        assert_eq!(run.log_path(), None, "no logs folder, no log");
        // A program that does not exist fails at step 1 with no code.
        let steps = vec![Step {
            label: "Ghost".into(),
            program: "no-such-program-for-larp".into(),
            args: Vec::new(),
            dir: dir.path().to_path_buf(),
        }];
        let mut run = UpdateRun::start(dir.path(), steps, None);
        wait_finished(&mut run);
        assert!(
            matches!(
                run.state(),
                RunState::Failed {
                    step: 1,
                    code: None,
                    ..
                }
            ),
            "{:?}",
            run.state()
        );
    }

    #[test]
    fn cancelling_kills_the_whole_process_tree_and_skips_later_steps() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let marker = dir.path().join("second-ran.txt");
        let steps = vec![
            // cmd starts ping: the tree has two processes. If the ping
            // survived, the pipes would stay open and the run would take 30 s.
            cmd_step(
                "Slow",
                "echo started & ping -n 30 127.0.0.1 > nul",
                dir.path(),
            ),
            cmd_step(
                "Second",
                &format!("echo x > {}", marker.display()),
                dir.path(),
            ),
        ];
        let mut run = UpdateRun::start(dir.path(), steps, None);
        // Wait for the first line, so the process is running.
        let began = Instant::now();
        loop {
            if run.tail().iter().any(|l| l.trim() == "started") {
                break;
            }
            assert!(
                began.elapsed() < Duration::from_secs(20),
                "it never started"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(matches!(
            run.state(),
            RunState::Running {
                step: 1,
                total: 2,
                ..
            }
        ));
        let cancelled_at = Instant::now();
        run.cancel();
        assert!(
            run.wait(Duration::from_secs(20)),
            "cancel did not end the run"
        );
        assert!(
            cancelled_at.elapsed() < Duration::from_secs(15),
            "took {:?}: the tree was not killed",
            cancelled_at.elapsed()
        );
        assert_eq!(run.state(), RunState::Cancelled);
        assert!(!marker.exists(), "the second step must not run");
        assert!(run.take_new_lines().iter().any(|l| l == "== cancelled"));
    }

    #[test]
    fn a_run_cancelled_before_it_begins_does_nothing() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let marker = dir.path().join("ran.txt");
        let steps = vec![cmd_step(
            "Only",
            &format!("echo x > {}", marker.display()),
            dir.path(),
        )];
        let mut run = UpdateRun::start(dir.path(), steps, None);
        run.cancel();
        wait_finished(&mut run);
        // Either it was stopped first, or it had already finished: never
        // failed, and a stopped one left no file.
        match run.state() {
            RunState::Cancelled => assert!(!marker.exists() || run.take_new_lines().len() >= 2),
            RunState::Succeeded(_) => {}
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn success_verifies_the_exe_and_reports_runtime_files_that_went_missing() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let release = dir.path().join("target").join("release");
        std::fs::create_dir_all(release.join("D3D12")).expect("D3D12");
        std::fs::create_dir_all(release.join("fsr")).expect("fsr");
        std::fs::write(release.join("SDL3.dll"), b"MZ").expect("SDL3");
        let exe = release.join("larp.exe");
        std::fs::write(&exe, b"old").expect("an exe");
        // The old exe is an hour old.
        let old = SystemTime::now() - Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(&exe)
            .expect("open")
            .set_modified(old)
            .expect("an old time");
        // The update rewrites larp.exe and (wrongly) removes SDL3.dll.
        let script = format!(
            "echo new > {} & del {}",
            exe.display(),
            release.join("SDL3.dll").display()
        );
        let mut run = UpdateRun::start(
            dir.path(),
            vec![cmd_step("Build", &script, dir.path())],
            None,
        );
        wait_finished(&mut run);
        let RunState::Succeeded(verification) = run.state() else {
            panic!("{:?}", run.state());
        };
        assert!(verification.exe_newer);
        assert!(verification.exe_built.is_some());
        assert_eq!(verification.missing_runtime, ["SDL3.dll"]);
        let text = run.take_new_lines().join("\n");
        assert!(
            text.contains("WARNING: SDL3.dll beside larp.exe is gone"),
            "{text}"
        );
        // An update that leaves everything and does not rebuild: exe not
        // newer, nothing missing.
        let mut run = UpdateRun::start(
            dir.path(),
            vec![cmd_step("Nothing", "echo idle", dir.path())],
            None,
        );
        wait_finished(&mut run);
        let RunState::Succeeded(verification) = run.state() else {
            panic!("{:?}", run.state());
        };
        assert!(!verification.exe_newer);
        // SDL3.dll was already gone before this run, so it is not reported.
        assert!(verification.missing_runtime.is_empty());
        // `verify` directly: a runtime file present before and gone now.
        let v = verify(
            dir.path(),
            Some(SystemTime::now()),
            &["D3D12", "SDL3.dll", "fsr"],
        );
        assert_eq!(v.missing_runtime, ["SDL3.dll"]);
        assert!(!v.exe_newer);
    }

    /// The real clone, read-only: a fetch, the state, the tools and a plan
    /// (never run). Run with `--ignored --nocapture`.
    #[test]
    #[ignore = "fetches from the real upstream of the clone named by EMU_LAUNCHER_LARP_REPO (read-only)"]
    fn the_real_larp_repo_report() {
        // Pass without doing anything unless a clone is named.
        let Some(path) = std::env::var_os("EMU_LAUNCHER_LARP_REPO") else {
            eprintln!("skipped: EMU_LAUNCHER_LARP_REPO is not set");
            return;
        };
        let repo = PathBuf::from(path);
        assert!(is_larp_repo(&repo), "no larp clone at {}", repo.display());
        let state = repo_state(&repo).expect("the state");
        println!("STATE {state:#?}");
        let status = check(&repo);
        println!("CHECK {status:#?}");
        let tools = check_tools(&repo);
        println!("TOOLS {tools:#?}");
        let running = larp_running(&repo, &crate::settings::larp_ini::running_larp_images());
        println!("LARP RUNNING {running}");
        println!(
            "PLAN {:#?}",
            plan_update(&repo, &state, &status, &tools, running)
        );
    }

    #[test]
    fn a_source_build_borrows_only_the_runtime_it_lacks_from_the_package() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let bin = dir.path().join("package").join("bin");
        let release = dir.path().join("clone").join("target").join("release");
        for (name, text) in [
            ("larp.exe", "package exe"),
            ("D3D12/D3D12Core.dll", "core"),
            ("D3D12/d3d12SDKLayers.dll", "layers"),
            ("fsr/amd_fidelityfx_loader_dx12.dll", "loader"),
            ("dlss/nvngx_dlss.dll", "dlss"),
            ("shader-replace/a.cso", "not borrowed"),
            ("SDL3.dll", "not borrowed either"),
        ] {
            let path = bin.join(name);
            std::fs::create_dir_all(path.parent().expect("a dir")).expect("dirs");
            std::fs::write(path, text).expect("a file");
        }
        // The build has its own D3D12Core.dll (different bytes) and nothing else.
        std::fs::create_dir_all(release.join("D3D12")).expect("release");
        std::fs::write(release.join("larp.exe"), "build exe").expect("exe");
        std::fs::write(release.join("D3D12").join("D3D12Core.dll"), "mine").expect("mine");
        let mut copied = copy_missing_runtime(&bin, &release).expect("copied");
        copied.sort();
        assert_eq!(
            copied,
            [
                "D3D12\\d3d12SDKLayers.dll",
                "dlss\\nvngx_dlss.dll",
                "fsr\\amd_fidelityfx_loader_dx12.dll"
            ]
        );
        let read = |p: PathBuf| std::fs::read_to_string(p).expect("file");
        assert_eq!(
            read(release.join("D3D12").join("D3D12Core.dll")),
            "mine",
            "never overwritten"
        );
        assert_eq!(
            read(release.join("D3D12").join("d3d12SDKLayers.dll")),
            "layers"
        );
        assert_eq!(read(release.join("dlss").join("nvngx_dlss.dll")), "dlss");
        assert_eq!(read(release.join("larp.exe")), "build exe");
        assert!(!release.join("shader-replace").exists() && !release.join("SDL3.dll").exists());
        // Again: nothing is missing, nothing is copied.
        assert!(
            copy_missing_runtime(&bin, &release)
                .expect("again")
                .is_empty()
        );
        // A package without those folders gives nothing; no package, no bin.
        assert!(
            copy_missing_runtime(&dir.path().join("empty"), &release)
                .expect("none")
                .is_empty()
        );
        assert_eq!(package_bin(&dir.path().join("package")), Some(bin));
        assert_eq!(package_bin(&dir.path().join("nothing")), None);
        assert!(RUNTIME_HINT.starts_with("Install larp once from Setup (one click)"));
    }

    #[test]
    fn a_finished_build_gets_the_runtime_before_it_is_looked_at() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let repo = dir.path().join("clone");
        let bin = dir.path().join("package").join("bin");
        std::fs::create_dir_all(bin.join("D3D12")).expect("bin");
        std::fs::write(bin.join("larp.exe"), "x").expect("exe");
        std::fs::write(bin.join("D3D12").join("D3D12Core.dll"), "core").expect("dll");
        std::fs::create_dir_all(repo.join("target").join("release")).expect("release");
        let steps = vec![cmd_step("Fine", "echo built", dir.path())];
        let mut run = UpdateRun::start_with_runtime(&repo, steps, None, Some(bin));
        wait_finished(&mut run);
        let state = run.state();
        assert!(matches!(state, RunState::Succeeded(_)), "{state:?}");
        assert!(
            repo.join("target")
                .join("release")
                .join("D3D12")
                .join("D3D12Core.dll")
                .is_file()
        );
        assert!(
            run.tail()
                .iter()
                .any(|l| l.contains("copied 1 runtime files")),
            "{:?}",
            run.tail()
        );
    }

    /// Drives the Setup tab's "Build from source" engine on a clone that is
    /// behind its upstream: the check, the plan, then the real run (`git pull
    /// --ff-only`, `cargo build --release --locked -p larp`) with the runtime
    /// borrowed from an installed package. Names (all required, nothing is
    /// written outside the clone): `EMU_LAUNCHER_SRC_E2E` (the clone),
    /// `EMU_LAUNCHER_E2E_PACKAGE_BIN` (a package's `bin` folder, read only).
    /// Run with `--ignored --nocapture`; the build takes a while.
    #[test]
    #[ignore = "pulls and builds the clone named by EMU_LAUNCHER_SRC_E2E (a long cargo build)"]
    fn the_real_source_build_through_the_engine() {
        let (Some(clone), Some(bin)) = (
            std::env::var_os("EMU_LAUNCHER_SRC_E2E"),
            std::env::var_os("EMU_LAUNCHER_E2E_PACKAGE_BIN"),
        ) else {
            eprintln!("skipped: EMU_LAUNCHER_SRC_E2E / EMU_LAUNCHER_E2E_PACKAGE_BIN not set");
            return;
        };
        let (repo, bin) = (PathBuf::from(clone), PathBuf::from(bin));
        assert!(is_larp_repo(&repo), "no larp clone at {}", repo.display());
        let git = |args: &[&str]| -> String {
            let out = Command::new("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .expect("git runs");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        println!("HEAD before: {}", git(&["log", "--oneline", "-1"]));
        let state = repo_state(&repo).expect("the state");
        let status = check(&repo);
        println!(
            "CHECK behind={} ahead={} new_tags={:?} error={:?}",
            status.behind, status.ahead, status.new_tags, status.error
        );
        assert!(status.behind > 0, "the clone should be behind its upstream");
        let tools = check_tools(&repo);
        println!("TOOLS {tools:?}");
        let plan = plan_update(&repo, &state, &status, &tools, false);
        let steps = match plan {
            Plan::Steps(steps) => steps,
            Plan::Refused(refusal) => {
                panic!("the Setup tab would show instead of a button: {refusal}")
            }
        };
        for step in &steps {
            println!("STEP {}: {}", step.label, step.command_line());
        }
        let began = std::time::Instant::now();
        let run = UpdateRun::start_with_runtime(&repo, steps, None, Some(bin.clone()));
        let deadline = began + Duration::from_secs(60 * 60);
        loop {
            for line in run.take_new_lines() {
                println!("RUN {line}");
            }
            if run.state().finished() || std::time::Instant::now() > deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        for line in run.take_new_lines() {
            println!("RUN {line}");
        }
        println!("DURATION {} s", began.elapsed().as_secs());
        let end = run.state();
        println!("END STATE {end:?}");
        let RunState::Succeeded(verification) = end else {
            panic!("the run did not succeed: {end:?}");
        };
        println!(
            "VERIFY exe_newer={} missing_runtime={:?}",
            verification.exe_newer, verification.missing_runtime
        );
        println!("HEAD after: {}", git(&["log", "--oneline", "-1"]));
        let upstream = git(&["rev-parse", "origin/amd-test"]);
        assert_eq!(
            git(&["rev-parse", "HEAD"]),
            upstream,
            "HEAD is the upstream's"
        );
        let release = repo.join("target").join("release");
        let exe = release.join("larp.exe");
        assert!(exe.is_file(), "larp.exe was built");
        println!(
            "BUILT larp.exe {} bytes, modified {:?}",
            std::fs::metadata(&exe).expect("meta").len(),
            std::fs::metadata(&exe).and_then(|m| m.modified()).ok()
        );
        for dir in BORROWED_RUNTIME_DIRS {
            let have: Vec<String> = std::fs::read_dir(release.join(dir))
                .map(|entries| {
                    entries
                        .flatten()
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            println!("RUNTIME {dir}: {have:?}");
            assert!(!have.is_empty(), "{dir} was borrowed from the package");
        }
    }
}
