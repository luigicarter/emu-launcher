//! The "Setup" tab both windows share: where larp's source is, whether
//! upstream has a newer release, and a button that updates and builds larp
//! (the engine is [`crate::larp_update`]). Everything slow (git, cargo)
//! runs on background threads; [`SetupState::tick`] collects the results
//! each frame, so the window never waits.
//!
//! The tab only ever runs the steps [`plan_update`] returns; when the plan
//! refuses, the refusal is shown instead of a button.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use eframe::egui;

use crate::larp_install::{self, InstallState};
use crate::larp_nv_profile::{self as nv_profile, NvState, SetResult, Status};
use crate::larp_update::{
    self as update, AUTO_CHECK_INTERVAL, Plan, RepoState, RunState, ToolReport, UpdateRun,
    UpdateStatus, Verification,
};
use crate::settings::{self, Settings, truncate_middle};
use crate::style::{self, Tone};

/// How many log lines the tab keeps.
const LOG_CAP: usize = 2000;
/// How many of them it draws.
const LOG_SHOWN: usize = 200;

// ---------------------------------------------------------------------------
// Pure helpers.

/// The text of the "update available" badge: the newest new release tag, else
/// the number of new commits. `None` when there is nothing to update (up to
/// date, local commits pausing updates, or the check failed).
pub fn update_badge(status: Option<&UpdateStatus>) -> Option<String> {
    let status = status?;
    if status.error.is_some() || status.behind == 0 || status.ahead > 0 {
        return None;
    }
    Some(match status.new_tags.first() {
        Some(tag) => tag.clone(),
        None => commits_text(status.behind),
    })
}

/// The muted line on the Play tab.
pub fn play_update_line(status: Option<&UpdateStatus>) -> Option<String> {
    update_badge(status).map(|badge| format!("larp update available ({badge}) — see Setup"))
}

/// "1 commit", "34 commits".
pub fn commits_text(count: usize) -> String {
    format!("{count} commit{}", if count == 1 { "" } else { "s" })
}

/// Why LAUNCH is off while larp is being built, if it is.
pub fn launch_blocked_note(building: bool) -> Option<&'static str> {
    building.then_some("larp is being built — wait for the Setup tab to finish")
}

/// The main button's label: an update when behind, else a rebuild.
pub fn primary_label(behind: usize) -> &'static str {
    if behind > 0 {
        "Update & build"
    } else {
        "Build"
    }
}

/// Whether the automatic check should start now: it is on, there is a clone,
/// none was tried yet this session, and it is [`update::due`].
pub fn should_auto_check(
    auto: bool,
    has_repo: bool,
    already_tried: bool,
    now: u64,
    last: Option<u64>,
) -> bool {
    auto && has_repo && !already_tried && update::due(now, last, AUTO_CHECK_INTERVAL)
}

/// Whether larp's releases are asked for now: at every start (once, after the
/// GPU scan told which build fits), as long as automatic checks are on. It is
/// one request, so there is no six-hour wait like the source clone's check.
pub fn should_check_releases_at_start(auto: bool, scanned: bool, already_tried: bool) -> bool {
    auto && scanned && !already_tried
}

/// Notes a finished check: stores `now` as the last check when it worked.
/// Returns whether `last` changed (settings.toml has to be saved).
pub fn record_check(last: &mut Option<u64>, now: u64, status: &UpdateStatus) -> bool {
    if status.error.is_some() {
        return false;
    }
    *last = Some(now);
    true
}

/// The Updates card's status, as lines with their tones.
pub fn status_lines(status: Option<&UpdateStatus>) -> Vec<(Tone, String)> {
    let Some(status) = status else {
        return vec![(Tone::Muted, "Reading…".to_string())];
    };
    if let Some(error) = &status.error {
        return vec![(Tone::Warn, error.clone())];
    }
    let mut lines = Vec::new();
    if status.ahead > 0 {
        lines.push((
            Tone::Warn,
            format!(
                "Your copy has {}; updates are paused",
                if status.ahead == 1 {
                    "1 local commit".to_string()
                } else {
                    format!("{} local commits", status.ahead)
                }
            ),
        ));
    }
    if status.behind > 0 && status.ahead == 0 {
        lines.push((
            Tone::Accent,
            format!(
                "Update available: {} new commit{}",
                status.behind,
                if status.behind == 1 { "" } else { "s" }
            ),
        ));
        for tag in &status.new_tags {
            lines.push((Tone::Accent, format!("new release {tag}")));
        }
    } else if status.behind == 0 && status.ahead == 0 {
        lines.push((Tone::Good, "Up to date".to_string()));
    }
    if let Some(warning) = &status.warning {
        lines.push((Tone::Warn, warning.clone()));
    }
    lines
}

/// "Last checked 3 h ago" / "Not checked yet".
pub fn last_checked_text(now: u64, last: Option<u64>) -> String {
    match last {
        Some(last) => format!(
            "Last checked {}",
            update::ago_text(now.saturating_sub(last))
        ),
        None => "Not checked yet".to_string(),
    }
}

// ---------------------------------------------------------------------------
// The state.

/// What a background load of a clone found.
struct Loaded {
    repo: PathBuf,
    state: Result<RepoState, String>,
    status: UpdateStatus,
}

/// What a window keeps for the Setup tab.
#[derive(Default)]
pub struct SetupState {
    /// The clone the data below is for.
    pub repo: Option<PathBuf>,
    pub repo_state: Option<RepoState>,
    pub repo_error: Option<String>,
    pub status: Option<UpdateStatus>,
    pub tools: Option<ToolReport>,
    /// larp.exe of the clone is running (looked at once a second).
    pub larp_running: bool,
    /// Where the update run is, mirrored from the run each frame.
    pub run_state: Option<RunState>,
    /// The run's output so far.
    pub log: Vec<String>,
    pub log_path: Option<PathBuf>,
    /// A problem to show (such as a folder that is not larp's).
    pub notice: Option<String>,
    run: Option<RunGuard>,
    run_handled: bool,
    checking: Option<Receiver<UpdateStatus>>,
    loading: Option<Receiver<Loaded>>,
    tools_rx: Option<Receiver<ToolReport>>,
    browse: Option<Receiver<Option<PathBuf>>>,
    /// The status is a real check's (it fetched); a reading of the refs
    /// does not replace it.
    status_from_check: bool,
    auto_tried: bool,
    /// The check in flight is the automatic one.
    check_auto: bool,
    last_probe: Option<Instant>,
    /// larp for this PC: the release check and the one-click install.
    pub install: InstallState,
    /// larp's one-time NVIDIA driver step: the status (read on a thread) and
    /// the attempt to set it up. Only used on an NVIDIA card.
    pub nv: NvState,
    /// The installed package's `bin` folder, where a source build borrows
    /// D3D12, FSR and DLSS from (read from the settings each frame).
    runtime_source: Option<PathBuf>,
    /// The automatic release check was decided this session.
    install_auto_tried: bool,
    /// Draws "Build from source (advanced)" open (the tests read its
    /// content; the window leaves it to the user, collapsed at first).
    pub advanced_open: bool,
}

/// Now, for the state's bookkeeping: a monotonic instant and unix seconds.
#[derive(Clone, Copy)]
pub struct Clock {
    pub instant: Instant,
    pub unix: u64,
}

impl Clock {
    pub fn now() -> Clock {
        Clock {
            instant: Instant::now(),
            unix: update::unix_now(),
        }
    }
}

impl SetupState {
    /// An update or build is running.
    pub fn building(&self) -> bool {
        matches!(self.run_state, Some(RunState::Running { .. }))
    }

    /// A check is running.
    pub fn checking(&self) -> bool {
        self.checking.is_some()
    }

    /// The update badge: an update of the installed release package when
    /// there is one, else the source clone's.
    pub fn badge(&self, settings: &Settings) -> Option<String> {
        self.install
            .available(settings)
            .or_else(|| update_badge(self.status.as_ref()))
    }

    /// The muted line on the Launch tab, when an update is waiting.
    pub fn play_line(&self, settings: &Settings) -> Option<String> {
        self.badge(settings)
            .map(|badge| format!("larp update available ({badge}) — see Setup"))
    }

    /// The plan, once everything it needs is read.
    pub fn plan(&self) -> Option<Plan> {
        let (repo, state, status, tools) = (
            self.repo.as_deref()?,
            self.repo_state.as_ref()?,
            self.status.as_ref()?,
            self.tools.as_ref()?,
        );
        Some(update::plan_update(
            repo,
            state,
            status,
            tools,
            self.larp_running,
        ))
    }

    /// Stops a running update (and the process tree it started). The windows
    /// call this when they close.
    pub fn cancel_run(&mut self) {
        if let Some(run) = &self.run {
            run.0.cancel();
        }
    }

    fn forget_repo(&mut self) {
        self.repo_state = None;
        self.repo_error = None;
        self.status = None;
        self.status_from_check = false;
        self.tools = None;
        self.loading = None;
        self.tools_rx = None;
        self.checking = None;
        self.notice = None;
    }

    /// Reads the clone's state and the counts from the refs as they are (no
    /// network), on a thread.
    fn start_load(&mut self, repo: &Path) {
        let (tx, rx) = channel();
        let repo = repo.to_path_buf();
        std::thread::spawn(move || {
            let state = update::repo_state(&repo);
            let status = update::check_local(&repo);
            let _ = tx.send(Loaded {
                repo,
                state,
                status,
            });
        });
        self.loading = Some(rx);
    }

    fn start_tools(&mut self, repo: &Path) {
        let (tx, rx) = channel();
        let repo = repo.to_path_buf();
        std::thread::spawn(move || {
            let _ = tx.send(update::check_tools(&repo));
        });
        self.tools_rx = Some(rx);
    }

    /// A real check (it fetches) on a thread. Not while one runs or while
    /// the clone is being updated.
    pub fn start_check(&mut self) {
        self.start_check_as(false);
    }

    /// The automatic check at start: a failure (no network, the repository
    /// gone, a rate limit) shows nothing and the last known state stays.
    fn start_check_auto(&mut self) {
        self.start_check_as(true);
    }

    fn start_check_as(&mut self, auto: bool) {
        let Some(repo) = self.repo.clone() else {
            return;
        };
        if self.checking.is_some() || self.building() {
            return;
        }
        self.check_auto = auto;
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(update::check(&repo));
        });
        self.checking = Some(rx);
    }

    fn start_browse(&mut self) {
        if self.browse.is_some() {
            return;
        }
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .set_title("Pick larp's source folder (the one with .larp-root)")
                .pick_folder();
            let _ = tx.send(picked);
        });
        self.browse = Some(rx);
    }

    /// Starts the plan's steps, when the plan has any and nothing else is
    /// going on. The tab never runs anything the plan refused.
    fn start_run(&mut self) {
        if self.building() || self.checking.is_some() {
            return;
        }
        let (Some(repo), Some(Plan::Steps(steps))) = (self.repo.clone(), self.plan()) else {
            return;
        };
        let run = UpdateRun::start_with_runtime(
            &repo,
            steps,
            Some(&settings::logs_dir("larp")),
            self.runtime_source.clone(),
        );
        self.log.clear();
        self.log_path = run.log_path().map(Path::to_path_buf);
        self.run_state = Some(run.state());
        self.run_handled = false;
        self.run = Some(RunGuard(run));
    }

    /// Collects what the background threads have finished, looks at larp
    /// once a second, and starts the automatic check when it is due. `repo`
    /// is the clone the settings point at (`None`: not found). Returns
    /// whether settings.toml has to be saved (the last-check time, or a
    /// folder picked with Browse).
    pub fn tick(
        &mut self,
        ctx: &egui::Context,
        repo: Option<PathBuf>,
        settings: &mut Settings,
        clock: Clock,
        images: &dyn Fn() -> Vec<PathBuf>,
    ) -> bool {
        let mut save = false;
        self.runtime_source = update::package_bin(&settings.larp_install_root());
        // larp's NVIDIA driver profile: read in the background at start and
        // again after a larp install or update, so it is ready when LAUNCH
        // is pressed.
        if std::mem::take(&mut self.install.finished_ok) {
            self.nv.invalidate();
        }
        let nvidia_exe = (self.install.vendor == Some(settings::GpuVendor::Nvidia))
            .then(|| settings.resolved_larp_exe())
            .flatten();
        self.nv.tick(nvidia_exe.as_deref());
        // The clone changed (first frame, Browse, Auto): read it again.
        if repo != self.repo && !self.building() {
            self.forget_repo();
            self.repo = repo.clone();
            if let Some(repo) = &repo {
                self.start_load(repo);
                self.start_tools(repo);
            }
        }
        if let Some(rx) = &self.loading {
            match rx.try_recv() {
                Ok(loaded) if Some(&loaded.repo) == self.repo.as_ref() => {
                    match loaded.state {
                        Ok(state) => {
                            self.repo_state = Some(state);
                            self.repo_error = None;
                        }
                        Err(error) => {
                            self.repo_state = None;
                            self.repo_error = Some(error);
                        }
                    }
                    // A real check's result is newer than the refs' reading.
                    if !self.status_from_check {
                        self.status = Some(loaded.status);
                    }
                    self.loading = None;
                }
                Ok(_) => self.loading = None,
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.loading = None,
            }
        }
        if let Some(rx) = &self.tools_rx {
            match rx.try_recv() {
                Ok(tools) => {
                    self.tools = Some(tools);
                    self.tools_rx = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.tools_rx = None,
            }
        }
        if let Some(rx) = &self.checking {
            match rx.try_recv() {
                Ok(status) => {
                    self.checking = None;
                    // An automatic check that failed says nothing; the time
                    // of the last check stays, so the next start tries again.
                    if !(self.check_auto && status.error.is_some()) {
                        save |= record_check(&mut settings.larp_last_check, clock.unix, &status);
                        self.status = Some(status);
                        self.status_from_check = true;
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.checking = None,
            }
        }
        if let Some(rx) = &self.browse {
            match rx.try_recv() {
                Ok(Some(picked)) => {
                    if update::is_larp_repo(&picked) {
                        settings.larp_repo = Some(picked);
                        self.notice = None;
                        save = true;
                    } else {
                        self.notice = Some(format!(
                            "{} is not larp's source folder (no {} file)",
                            picked.display(),
                            update::ROOT_MARKER
                        ));
                    }
                    self.browse = None;
                }
                Ok(None) => self.browse = None,
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.browse = None,
            }
        }
        // larp running: once a second, and only with a clone to look at.
        if let Some(repo) = &self.repo
            && self
                .last_probe
                .is_none_or(|at| clock.instant.duration_since(at) >= Duration::from_secs(1))
        {
            self.last_probe = Some(clock.instant);
            self.larp_running = update::larp_running(repo, &images());
        }
        // The run.
        if let Some(run) = &self.run {
            self.log.extend(run.0.take_new_lines());
            if self.log.len() > LOG_CAP {
                let drop = self.log.len() - LOG_CAP;
                self.log.drain(..drop);
            }
            let state = run.0.state();
            if state.finished() && !self.run_handled {
                self.run_handled = true;
                // The clone moved: read it again, from the refs (no network).
                self.status_from_check = false;
                if let Some(repo) = self.repo.clone() {
                    self.start_load(&repo);
                }
            }
            self.run_state = Some(state);
        }
        // larp for this PC: its background work, and the automatic release
        // check (once per session, after the GPU scan, when due).
        let release_due = should_check_releases_at_start(
            settings.larp_auto_check,
            self.install.scanned,
            self.install_auto_tried,
        );
        save |= self.install.tick(settings, clock.unix);
        if self.install.scanned {
            self.install_auto_tried = true;
        }
        if release_due {
            self.install.start_check(settings, false);
        }
        // The automatic check of a source clone: once per session, when due.
        let has_repo = self.repo.is_some();
        if should_auto_check(
            settings.larp_auto_check,
            has_repo,
            self.auto_tried,
            clock.unix,
            settings.larp_last_check,
        ) {
            self.start_check_auto();
        }
        if has_repo {
            self.auto_tried = true;
        }
        if self.building()
            || self.checking.is_some()
            || self.loading.is_some()
            || self.install.busy()
        {
            ctx.request_repaint_after(Duration::from_millis(200));
        } else {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        save
    }
}

/// An update run that is cancelled (its process tree killed) when this is
/// dropped, so closing the window never leaves a cargo behind.
struct RunGuard(UpdateRun);

impl Drop for RunGuard {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

// ---------------------------------------------------------------------------
// Drawing.

fn small(ui: &mut egui::Ui, text: impl Into<String>, tone: Tone) {
    style::note(ui, text, tone);
}

fn row(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    style::row(ui, label, |ui| {
        ui.add_space(0.0);
        add(ui)
    });
}

/// `text` cut to `max` characters with a closing `…`.
fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let head: String = text.chars().take(max.saturating_sub(1)).collect();
        format!("{}…", head.trim_end())
    }
}

/// What the larp card says about the installed version: the tag, the short
/// hash and the subject (cut to `subject_max` characters).
fn installed_text(state: &RepoState, subject_max: usize) -> String {
    let tag = state.head_tag.as_deref().unwrap_or("no tag");
    format!(
        "{tag} · {} · {}",
        state.head,
        cut(&state.head_subject, subject_max)
    )
}

fn channel_text(state: &RepoState) -> String {
    format!(
        "{} -> {}",
        state.branch.as_deref().unwrap_or("(detached HEAD)"),
        state.upstream.as_deref().unwrap_or("no upstream")
    )
}

fn built_text(state: &RepoState, now: u64) -> String {
    match state
        .exe_built
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
    {
        Some(built) => format!(
            "built {}",
            update::ago_text(now.saturating_sub(built.as_secs()))
        ),
        None => "not built yet".to_string(),
    }
}

/// The larp card.
fn larp_card(
    ui: &mut egui::Ui,
    state: &mut SetupState,
    settings: &mut Settings,
    now: u64,
    compact: bool,
) {
    style::section(ui, "larp", |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        let Some(repo) = state.repo.clone() else {
            small(
                ui,
                "larp's source folder not found — pick it with Browse…",
                Tone::Warn,
            );
            browse_row(ui, state, settings, compact);
            if let Some(notice) = &state.notice {
                small(ui, notice.clone(), Tone::Warn);
            }
            return;
        };
        ui.scope(|ui| {
            row(ui, "Folder", |ui| {
                let max = if compact { 30 } else { 54 };
                ui.label(
                    egui::RichText::new(truncate_middle(&repo.display().to_string(), max))
                        .size(style::size::SMALL),
                )
                .on_hover_text(repo.display().to_string());
            });
            match (&state.repo_state, &state.repo_error) {
                (Some(repo_state), _) => {
                    row(ui, "Channel", |ui| {
                        ui.label(
                            egui::RichText::new(channel_text(repo_state)).size(style::size::SMALL),
                        );
                    });
                    row(ui, "Installed", |ui| {
                        let max = if compact { 34 } else { 62 };
                        ui.label(
                            egui::RichText::new(installed_text(repo_state, max))
                                .size(style::size::SMALL),
                        )
                        .on_hover_text(installed_text(repo_state, usize::MAX));
                    });
                    row(ui, "larp.exe", |ui| {
                        ui.label(
                            egui::RichText::new(built_text(repo_state, now))
                                .size(style::size::SMALL)
                                .color(style::muted(ui)),
                        );
                    });
                    row(ui, "State", |ui| {
                        if repo_state.dirty {
                            let shown: Vec<&str> = repo_state
                                .changes
                                .iter()
                                .take(4)
                                .map(String::as_str)
                                .collect();
                            let more = repo_state.changes.len().saturating_sub(shown.len());
                            ui.label(
                                egui::RichText::new(format!(
                                    "local changes: {}{}",
                                    shown.join(", "),
                                    if more > 0 {
                                        format!(" and {more} more")
                                    } else {
                                        String::new()
                                    }
                                ))
                                .size(style::size::SMALL)
                                .color(style::error(ui)),
                            );
                        } else {
                            ui.label(
                                egui::RichText::new("clean")
                                    .size(style::size::SMALL)
                                    .color(style::OK),
                            );
                        }
                    });
                }
                (None, Some(error)) => {
                    row(ui, "State", |ui| {
                        ui.label(
                            egui::RichText::new(error)
                                .size(style::size::SMALL)
                                .color(style::error(ui)),
                        );
                    });
                }
                (None, None) => {
                    row(ui, "State", |ui| {
                        ui.label(
                            egui::RichText::new("Reading…")
                                .size(style::size::SMALL)
                                .color(style::muted(ui)),
                        );
                    });
                }
            }
        });
        ui.add_space(4.0);
        browse_row(ui, state, settings, compact);
        if let Some(notice) = &state.notice {
            small(ui, notice.clone(), Tone::Warn);
        }
    });
}

/// Browse… (a folder dialog) and Auto (forget the chosen folder).
fn browse_row(ui: &mut egui::Ui, state: &mut SetupState, settings: &mut Settings, compact: bool) {
    ui.horizontal(|ui| {
        let button = |ui: &mut egui::Ui, text: &str| {
            if compact {
                ui.small_button(text).clicked()
            } else {
                ui.button(text).clicked()
            }
        };
        if button(ui, "Browse…") {
            state.start_browse();
        }
        if settings.larp_repo.is_some() && button(ui, "Auto") {
            settings.larp_repo = None;
            state.notice = None;
        }
    });
}

/// The Updates card. Returns whether settings.toml has to be saved.
fn updates_card(
    ui: &mut egui::Ui,
    state: &mut SetupState,
    settings: &mut Settings,
    now: u64,
    compact: bool,
) -> bool {
    let mut save = false;
    style::section(ui, "Updates", |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        small(
            ui,
            last_checked_text(now, settings.larp_last_check),
            Tone::Muted,
        );
        for (tone, text) in status_lines(state.status.as_ref()) {
            small(ui, text, tone);
        }
        if let Some(status) = &state.status
            && !status.commits.is_empty()
        {
            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .id_salt("setup-commits")
                .max_height(if compact { 110.0 } else { 150.0 })
                .show(ui, |ui| {
                    for commit in &status.commits {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(format!("{}  {}", commit.hash, commit.subject))
                                    .monospace()
                                    .size(style::size::MONO)
                                    .color(style::muted(ui)),
                            )
                            .truncate(),
                        );
                    }
                });
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let can_check = state.repo.is_some() && !state.checking() && !state.building();
            if ui
                .add_enabled_ui(can_check, |ui| style::secondary_button(ui, "Check now"))
                .inner
                .clicked()
            {
                state.start_check();
            }
            if state.checking() {
                ui.add(egui::Spinner::new().size(14.0));
                small(ui, "Checking…", Tone::Muted);
            }
        });
        if ui
            .checkbox(
                &mut settings.larp_auto_check,
                "Check for updates when the launcher starts",
            )
            .changed()
        {
            save = true;
        }
    });
    save
}

/// The result of a finished run, as lines to draw.
fn result_lines(state: &RunState, log_path: Option<&Path>, now: u64) -> Vec<(Tone, String)> {
    match state {
        RunState::Running { .. } => Vec::new(),
        RunState::Cancelled => vec![(Tone::Muted, "Cancelled".to_string())],
        RunState::Failed {
            label, code, tail, ..
        } => {
            let mut lines = vec![(
                Tone::Bad,
                format!(
                    "Failed at {label} ({})",
                    code.map_or("no exit code".to_string(), |c| format!("exit {c}"))
                ),
            )];
            lines.extend(
                tail.iter()
                    .rev()
                    .take(6)
                    .rev()
                    .map(|l| (Tone::Muted, l.clone())),
            );
            if let Some(path) = log_path {
                lines.push((Tone::Muted, format!("Log: {}", path.display())));
            }
            lines
        }
        RunState::Succeeded(verification) => succeeded_lines(verification, now),
    }
}

fn succeeded_lines(verification: &Verification, now: u64) -> Vec<(Tone, String)> {
    let built = verification
        .exe_built
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|t| update::ago_text(now.saturating_sub(t.as_secs())))
        .unwrap_or_else(|| "not found".to_string());
    let mut lines = vec![(
        Tone::Good,
        format!("larp updated and built — larp.exe built {built}"),
    )];
    if !verification.exe_newer {
        lines.push((
            Tone::Muted,
            "larp.exe was not rewritten (nothing newer to build)".to_string(),
        ));
    }
    if !verification.missing_runtime.is_empty() {
        lines.push((
            Tone::Bad,
            format!(
                "Missing beside larp.exe after the update: {} — restore them from your backup",
                verification.missing_runtime.join(", ")
            ),
        ));
    }
    lines.push((
        Tone::Muted,
        "The next game start may recompile shaders if larp's shader translator changed."
            .to_string(),
    ));
    lines
}

/// The Build card.
fn build_card(ui: &mut egui::Ui, state: &mut SetupState, now: u64, compact: bool) {
    style::section(ui, "Build", |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        match &state.tools {
            Some(tools) => {
                for (name, tool) in [
                    ("git", &tools.git),
                    ("cargo", &tools.cargo),
                    ("dxc", &tools.dxc),
                ] {
                    let (text, tone) = match tool {
                        update::ToolStatus::Found(version) => (version.clone(), Tone::Muted),
                        update::ToolStatus::Missing(_) => ("missing".to_string(), Tone::Bad),
                    };
                    let color = tone.color(ui);
                    let line = ui.add(
                        egui::Label::new(
                            egui::RichText::new(format!("{name}: {text}"))
                                .size(style::size::SMALL)
                                .color(color),
                        )
                        .truncate(),
                    );
                    if let update::ToolStatus::Missing(why) = tool {
                        line.on_hover_text(why);
                    }
                }
            }
            None => small(ui, "Looking for git, cargo and dxc…", Tone::Muted),
        }
        ui.add_space(6.0);
        if let Some(RunState::Running { step, total, label }) = &state.run_state {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(14.0));
                ui.label(
                    egui::RichText::new(format!("Step {step} of {total}: {label}")).size(12.0),
                );
            });
            log_view(ui, &state.log, compact);
            if style::secondary_button(ui, "Cancel").clicked() {
                state.cancel_run();
            }
            return;
        }
        // The primary button, or why there is none.
        let behind = state.status.as_ref().map_or(0, |s| s.behind);
        match state.plan() {
            Some(Plan::Steps(_)) => {
                let enabled = !state.checking();
                if ui
                    .add_enabled_ui(enabled, |ui| {
                        style::button(
                            ui,
                            style::ButtonKind::Primary,
                            primary_label(behind),
                            egui::vec2(180.0, 38.0),
                            false,
                            None,
                        )
                    })
                    .inner
                    .clicked()
                {
                    state.start_run();
                }
            }
            Some(Plan::Refused(refusal)) => {
                small(ui, refusal.to_string(), Tone::Warn);
            }
            None if state.repo.is_none() => {}
            None => small(ui, "Reading…", Tone::Muted),
        }
        // The last run's result and log.
        if let Some(run_state) = &state.run_state {
            ui.add_space(6.0);
            for (tone, text) in result_lines(run_state, state.log_path.as_deref(), now) {
                small(ui, text, tone);
            }
            if matches!(run_state, RunState::Failed { .. })
                && let Some(dir) = state.log_path.as_deref().and_then(Path::parent)
                && style::small_button(ui, "Open log folder").clicked()
            {
                let _ = std::process::Command::new("explorer").arg(dir).spawn();
            }
            if !state.log.is_empty() {
                ui.add_space(4.0);
                log_view(ui, &state.log, compact);
            }
        }
    });
}

/// The live log: the last lines in monospace, following the end.
fn log_view(ui: &mut egui::Ui, log: &[String], compact: bool) {
    let height = if compact { 130.0 } else { 170.0 };
    egui::Frame::new()
        .fill(style::BG)
        .corner_radius(egui::CornerRadius::same(style::WIDGET_RADIUS))
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("setup-log")
                .max_height(height)
                .auto_shrink([false, true])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    let from = log.len().saturating_sub(LOG_SHOWN);
                    for line in &log[from..] {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(line)
                                    .monospace()
                                    .size(style::size::MONO)
                                    .color(style::text(ui)),
                            )
                            .truncate(),
                        );
                    }
                });
        });
}

/// The text of the NVIDIA driver profile row for a status.
pub fn nv_row_text(status: Option<&Status>) -> Option<String> {
    Some(match status? {
        Status::Set(mib) => format!("NVIDIA driver profile: shader heap {mib} MiB (set)"),
        Status::NotSet => "NVIDIA driver profile: not set (the driver's 512 MiB)".to_string(),
        Status::NotNvidia => return None,
        Status::Unknown(_) => "NVIDIA driver profile: could not be read".to_string(),
    })
}

/// larp's NVIDIA driver profile row and its button, for an NVIDIA card with a
/// larp.exe only (never for AMD or Intel). The one-time question is asked at
/// the first launch; this is for doing it any time.
fn nvidia_row(ui: &mut egui::Ui, state: &mut SetupState, settings: &Settings) {
    if state.install.vendor != Some(settings::GpuVendor::Nvidia) {
        return;
    }
    let Some(exe) = settings.resolved_larp_exe() else {
        return;
    };
    let text = match nv_row_text(state.nv.status.as_ref()) {
        Some(text) => text,
        None if state.nv.status.is_none() => "NVIDIA driver profile: checking…".to_string(),
        None => return,
    };
    let tone = match (&state.nv.status, state.nv.setting() || state.nv.checking()) {
        (_, true) => Tone::Muted,
        (Some(Status::Set(_)), _) => Tone::Good,
        (Some(Status::NotSet), _) => Tone::Warn,
        (Some(Status::Unknown(_)), _) => Tone::Bad,
        _ => Tone::Muted,
    };
    style::card_untitled(ui, |ui| {
        style::status_row(ui, tone, &text, None);
        ui.horizontal(|ui| {
            let busy = state.nv.setting() || state.nv.checking();
            if ui
                .add_enabled_ui(!busy, |ui| {
                    style::secondary_button(ui, "Set up (asks for admin once)")
                })
                .inner
                .clicked()
            {
                let mb = nv_profile::choose_mb(state.install.vram_bytes.unwrap_or(0));
                state.nv.start_set(&exe, mb);
            }
            if state.nv.setting() {
                ui.add(egui::Spinner::new().size(14.0));
                small(ui, "Waiting for Windows…", Tone::Muted);
            }
        });
        if let Some(result) = &state.nv.last_result {
            let tone = match result {
                SetResult::Done(_) => Tone::Good,
                SetResult::Declined => Tone::Muted,
                SetResult::Failed(_) => Tone::Bad,
            };
            small(ui, result.message(), tone);
        }
    });
}

/// Draws the Setup tab. `now` is unix seconds. Returns whether settings.toml
/// has to be saved.
pub fn setup_tab(
    ui: &mut egui::Ui,
    state: &mut SetupState,
    settings: &mut Settings,
    now: u64,
    compact: bool,
) -> bool {
    let mut save = larp_install::install_section(ui, &mut state.install, settings);
    larp_install::versions_section(ui, &mut state.install, settings);
    nvidia_row(ui, state, settings);
    // A source build is updated here: its section opens by itself.
    let source_build = matches!(
        crate::larp_location::classify(settings),
        crate::larp_location::Kind::Source { .. }
    );
    style::collapsing_card(
        ui,
        "setup-build-from-source",
        "Build from source (advanced)",
        None,
        false,
        (state.advanced_open || source_build).then_some(true),
        |ui| {
            larp_card(ui, state, settings, now, compact);
            style::divider(ui);
            let found = state.repo.is_some();
            ui.add_enabled_ui(found, |ui| {
                save |= updates_card(ui, state, settings, now, compact);
                style::divider(ui);
                build_card(ui, state, now, compact);
            });
        },
    );
    save
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::larp_update::{Commit, ToolStatus};
    use std::time::SystemTime;

    fn status(behind: usize, ahead: usize, tags: &[&str]) -> UpdateStatus {
        UpdateStatus {
            checked_at: SystemTime::now(),
            behind,
            ahead,
            commits: (0..behind.min(3))
                .map(|i| Commit {
                    hash: format!("abc{i}234"),
                    subject: format!("Subject number {i}"),
                })
                .collect(),
            new_tags: tags.iter().map(|t| t.to_string()).collect(),
            error: None,
            warning: None,
        }
    }

    fn repo_state(dirty: &[&str]) -> RepoState {
        RepoState {
            branch: Some("amd-test".into()),
            head: "88f6950".into(),
            head_subject: "AMD: fix black textures".into(),
            head_tag: Some("v1.0.11-amd".into()),
            upstream: Some("origin/amd-test".into()),
            dirty: !dirty.is_empty(),
            changes: dirty.iter().map(|p| p.to_string()).collect(),
            exe_built: Some(SystemTime::now() - Duration::from_secs(3 * 3600)),
        }
    }

    fn tools(ok: bool) -> ToolReport {
        ToolReport {
            git: ToolStatus::Found("git version 2.53.0.windows.2".into()),
            cargo: ToolStatus::Found("cargo 1.98.1".into()),
            dxc: if ok {
                ToolStatus::Found(r"C:\Kits\10.0.26100.0\x64\dxc.exe".into())
            } else {
                ToolStatus::Missing("no dxc.exe".into())
            },
        }
    }

    /// A state for a clone at `D:\larp` with everything read.
    fn loaded(status: UpdateStatus, dirty: &[&str]) -> SetupState {
        SetupState {
            repo: Some(PathBuf::from(r"D:\larp")),
            repo_state: Some(repo_state(dirty)),
            status: Some(status),
            tools: Some(tools(true)),
            ..Default::default()
        }
    }

    /// Every text a headless pass of the tab draws.
    fn drawn(state: &mut SetupState, settings: &mut Settings, compact: bool) -> String {
        fn collect(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(text) => out.push(text.galley.text().to_string()),
                egui::epaint::Shape::Vec(shapes) => {
                    shapes.iter().for_each(|shape| collect(shape, out))
                }
                _ => {}
            }
        }
        state.advanced_open = true;
        let ctx = egui::Context::default();
        let mut output = egui::FullOutput::default();
        for _ in 0..2 {
            output = ctx.run_ui(egui::RawInput::default(), |ui| {
                setup_tab(ui, state, settings, update::unix_now(), compact);
            });
            output.textures_delta.clear();
        }
        let mut lines = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut lines);
        }
        lines.join("\n")
    }

    // -- pure helpers -------------------------------------------------------

    #[test]
    fn the_badge_is_the_newest_tag_or_the_commit_count() {
        assert_eq!(update_badge(None), None);
        assert_eq!(update_badge(Some(&status(0, 0, &[]))), None);
        assert_eq!(
            update_badge(Some(&status(34, 0, &["v1.1.0-amd", "v1.1.0"]))).as_deref(),
            Some("v1.1.0-amd")
        );
        assert_eq!(
            update_badge(Some(&status(34, 0, &[]))).as_deref(),
            Some("34 commits")
        );
        assert_eq!(
            update_badge(Some(&status(1, 0, &[]))).as_deref(),
            Some("1 commit")
        );
        // Local commits pause updates: no badge. A failed check: none.
        assert_eq!(update_badge(Some(&status(3, 1, &["v2"]))), None);
        let mut failed = status(3, 0, &[]);
        failed.error = Some("no network".into());
        assert_eq!(update_badge(Some(&failed)), None);
        assert_eq!(
            play_update_line(Some(&status(34, 0, &["v1.1.0-amd"]))).as_deref(),
            Some("larp update available (v1.1.0-amd) — see Setup")
        );
        assert_eq!(
            play_update_line(Some(&status(5, 0, &[]))).as_deref(),
            Some("larp update available (5 commits) — see Setup")
        );
        assert_eq!(play_update_line(Some(&status(0, 0, &[]))), None);
    }

    #[test]
    fn launch_is_blocked_only_while_building() {
        assert_eq!(launch_blocked_note(false), None);
        assert_eq!(
            launch_blocked_note(true),
            Some("larp is being built — wait for the Setup tab to finish")
        );
        // The state's own flag follows the run state.
        let mut state = SetupState::default();
        assert!(!state.building());
        state.run_state = Some(RunState::Running {
            step: 1,
            total: 2,
            label: "Build larp".into(),
        });
        assert!(state.building());
        assert!(launch_blocked_note(state.building()).is_some());
        for finished in [
            RunState::Cancelled,
            RunState::Failed {
                step: 1,
                label: "x".into(),
                code: Some(1),
                tail: Vec::new(),
            },
            RunState::Succeeded(Verification {
                exe_newer: true,
                exe_built: None,
                missing_runtime: Vec::new(),
            }),
        ] {
            state.run_state = Some(finished);
            assert!(!state.building());
            assert_eq!(launch_blocked_note(state.building()), None);
        }
    }

    #[test]
    fn the_main_button_updates_when_behind_and_builds_when_not() {
        assert_eq!(primary_label(34), "Update & build");
        assert_eq!(primary_label(1), "Update & build");
        assert_eq!(primary_label(0), "Build");
    }

    #[test]
    fn the_status_lines_say_what_the_check_found() {
        assert_eq!(status_lines(None), [(Tone::Muted, "Reading…".to_string())]);
        assert_eq!(
            status_lines(Some(&status(0, 0, &[]))),
            [(Tone::Good, "Up to date".to_string())]
        );
        assert_eq!(
            status_lines(Some(&status(34, 0, &["v1.1.0-amd", "v1.1.0"]))),
            [
                (Tone::Accent, "Update available: 34 new commits".to_string()),
                (Tone::Accent, "new release v1.1.0-amd".to_string()),
                (Tone::Accent, "new release v1.1.0".to_string()),
            ]
        );
        assert_eq!(
            status_lines(Some(&status(1, 0, &[]))),
            [(Tone::Accent, "Update available: 1 new commit".to_string())]
        );
        // Local commits: paused, whatever upstream has.
        assert_eq!(
            status_lines(Some(&status(0, 2, &[]))),
            [(
                Tone::Warn,
                "Your copy has 2 local commits; updates are paused".to_string()
            )]
        );
        assert_eq!(
            status_lines(Some(&status(5, 1, &["v2"]))),
            [(
                Tone::Warn,
                "Your copy has 1 local commit; updates are paused".to_string()
            )]
        );
        // An error, and a warning next to a good result.
        let mut failed = status(0, 0, &[]);
        failed.error = Some("git fetch failed".into());
        assert_eq!(
            status_lines(Some(&failed)),
            [(Tone::Warn, "git fetch failed".to_string())]
        );
        let mut warned = status(0, 0, &[]);
        warned.warning = Some("upstream moved the tag v1.0.11; your local tag was kept".into());
        assert_eq!(
            status_lines(Some(&warned)),
            [
                (Tone::Good, "Up to date".to_string()),
                (
                    Tone::Warn,
                    "upstream moved the tag v1.0.11; your local tag was kept".to_string()
                )
            ]
        );
        assert_eq!(last_checked_text(10_000, None), "Not checked yet");
        assert_eq!(
            last_checked_text(20_000, Some(20_000 - 3 * 3600)),
            "Last checked 3 h ago"
        );
        assert_eq!(
            last_checked_text(100, Some(500)),
            "Last checked just now",
            "clock went back"
        );
    }

    #[test]
    fn the_auto_check_runs_once_when_on_with_a_clone_and_due() {
        let six = AUTO_CHECK_INTERVAL.as_secs();
        let now = 1_800_000_000;
        // Due and wanted.
        assert!(should_auto_check(true, true, false, now, None));
        assert!(should_auto_check(true, true, false, now, Some(now - six)));
        // Not due yet.
        assert!(!should_auto_check(
            true,
            true,
            false,
            now,
            Some(now - six + 1)
        ));
        // Off, no clone, or already tried this session.
        assert!(!should_auto_check(false, true, false, now, None));
        assert!(!should_auto_check(true, false, false, now, None));
        assert!(!should_auto_check(true, true, true, now, None));
    }

    #[test]
    fn a_finished_check_is_remembered_only_when_it_worked() {
        let mut last = None;
        let mut failed = status(0, 0, &[]);
        failed.error = Some("no network".into());
        assert!(!record_check(&mut last, 1_000, &failed));
        assert_eq!(last, None, "a failed check is retried next start");
        assert!(record_check(&mut last, 1_000, &status(3, 0, &[])));
        assert_eq!(last, Some(1_000));
        assert!(record_check(&mut last, 2_000, &status(0, 0, &[])));
        assert_eq!(last, Some(2_000));
    }

    /// `tick` with an injected clock and finished channels: no threads, no
    /// git, no network. A check's result is stored and its time persisted;
    /// nothing starts without a clone.
    #[test]
    fn tick_collects_a_check_and_persists_the_time_with_an_injected_clock() {
        let ctx = egui::Context::default();
        let mut state = SetupState::default();
        let mut settings = Settings::default();
        let none = || Vec::new();
        let clock = Clock {
            instant: Instant::now(),
            unix: 1_800_000_000,
        };
        // No clone: nothing is spawned, nothing is due, nothing to save.
        assert!(!state.tick(&ctx, None, &mut settings, clock, &none));
        assert!(!state.checking() && state.status.is_none());
        // A finished check arrives.
        let (tx, rx) = channel();
        tx.send(status(34, 0, &["v1.1.0-amd"])).expect("sent");
        state.checking = Some(rx);
        assert!(state.checking());
        assert!(
            state.tick(&ctx, None, &mut settings, clock, &none),
            "settings.toml changed"
        );
        assert_eq!(settings.larp_last_check, Some(1_800_000_000));
        assert!(!state.checking());
        assert_eq!(state.badge(&settings).as_deref(), Some("v1.1.0-amd"));
        // A failed one is shown but not remembered.
        let (tx, rx) = channel();
        let mut failed = status(0, 0, &[]);
        failed.error = Some("offline".into());
        tx.send(failed).expect("sent");
        state.checking = Some(rx);
        let later = Clock {
            unix: 1_800_000_100,
            ..clock
        };
        assert!(!state.tick(&ctx, None, &mut settings, later, &none));
        assert_eq!(settings.larp_last_check, Some(1_800_000_000));
        assert!(state.status.as_ref().is_some_and(|s| s.error.is_some()));
        // The automatic check at start that fails (no network, the repository
        // gone, a rate limit) shows nothing: the last good state stays and the
        // time of the last check is not touched.
        let (tx, rx) = channel();
        tx.send(status(34, 0, &["v1.1.0-amd"])).expect("sent");
        state.checking = Some(rx);
        state.check_auto = false;
        state.tick(&ctx, None, &mut settings, later, &none);
        assert_eq!(settings.larp_last_check, Some(1_800_000_100));
        for why in [
            "offline",
            "HTTP 404",
            "rate limit exceeded",
            "not a repository",
        ] {
            let (tx, rx) = channel();
            let mut failed = status(0, 0, &[]);
            failed.error = Some(why.into());
            tx.send(failed).expect("sent");
            state.checking = Some(rx);
            state.check_auto = true;
            let much_later = Clock {
                unix: 1_800_009_999,
                ..clock
            };
            assert!(!state.tick(&ctx, None, &mut settings, much_later, &none));
            assert_eq!(settings.larp_last_check, Some(1_800_000_100), "{why}");
            assert!(
                state.status.as_ref().is_some_and(|s| s.error.is_none()),
                "{why}: the last good state stays"
            );
            assert_eq!(state.badge(&settings).as_deref(), Some("v1.1.0-amd"));
        }
    }

    #[test]
    fn a_folder_picked_with_browse_is_taken_only_if_it_is_larps() {
        let ctx = egui::Context::default();
        let none = || Vec::new();
        let clock = Clock::now();
        let dir = tempfile::tempdir().expect("a temp dir");
        let plain = dir.path().join("plain");
        let larp = dir.path().join("larp");
        std::fs::create_dir_all(&plain).expect("dir");
        std::fs::create_dir_all(larp.join(".git")).expect("dir");
        std::fs::write(larp.join(".larp-root"), "").expect("marker");
        let mut state = SetupState::default();
        let mut settings = Settings::default();
        // Not larp's: refused with a notice.
        let (tx, rx) = channel();
        tx.send(Some(plain.clone())).expect("sent");
        state.browse = Some(rx);
        assert!(!state.tick(&ctx, None, &mut settings, clock, &none));
        assert_eq!(settings.larp_repo, None);
        assert!(
            state
                .notice
                .as_deref()
                .is_some_and(|n| n.contains("not larp's source folder"))
        );
        // Larp's: stored, to be saved.
        let (tx, rx) = channel();
        tx.send(Some(larp.clone())).expect("sent");
        state.browse = Some(rx);
        assert!(state.tick(&ctx, None, &mut settings, clock, &none));
        assert_eq!(settings.larp_repo, Some(larp));
        assert_eq!(state.notice, None);
        // Cancelling the dialog changes nothing.
        let (tx, rx) = channel();
        tx.send(None).expect("sent");
        state.browse = Some(rx);
        assert!(!state.tick(&ctx, None, &mut settings, clock, &none));
    }

    #[test]
    fn the_tab_only_runs_what_the_plan_allows() {
        // Dirty tree: the plan refuses, so a run never starts.
        let mut state = loaded(status(3, 0, &[]), &["crates/a.rs"]);
        assert!(matches!(state.plan(), Some(Plan::Refused(_))));
        state.start_run();
        assert!(state.run.is_none() && state.run_state.is_none());
        // larp running: refused too.
        let mut state = loaded(status(3, 0, &[]), &[]);
        state.larp_running = true;
        state.start_run();
        assert!(state.run.is_none());
        // Still reading (no tools yet): no plan, no run.
        let mut state = loaded(status(3, 0, &[]), &[]);
        state.tools = None;
        assert!(state.plan().is_none());
        state.start_run();
        assert!(state.run.is_none());
        // A check in flight blocks it as well.
        let mut state = loaded(status(3, 0, &[]), &[]);
        let (_tx, rx) = channel();
        state.checking = Some(rx);
        state.start_run();
        assert!(state.run.is_none());
    }

    // -- headless renders -------------------------------------------------------

    #[test]
    fn no_repo_says_so_and_offers_only_browse() {
        for compact in [false, true] {
            let mut state = SetupState::default();
            let mut settings = Settings::default();
            let page = drawn(&mut state, &mut settings, compact);
            assert!(
                page.contains("larp's source folder not found — pick it with Browse…"),
                "{page}"
            );
            assert!(page.contains("Browse…"), "{page}");
            // The other cards are there but disabled, with nothing to act on.
            assert!(page.contains("Updates") && page.contains("Build"), "{page}");
            assert!(!page.contains("Update & build"), "{page}");
            assert!(!page.contains("Up to date"), "{page}");
        }
    }

    #[test]
    fn up_to_date_shows_the_install_the_tools_and_a_build_button() {
        for compact in [false, true] {
            let mut state = loaded(status(0, 0, &[]), &[]);
            let mut settings = Settings {
                larp_last_check: Some(update::unix_now() - 3 * 3600),
                ..Default::default()
            };
            let page = drawn(&mut state, &mut settings, compact);
            assert!(page.contains("amd-test -> origin/amd-test"), "{page}");
            assert!(
                page.contains("v1.0.11-amd · 88f6950 · AMD: fix black textures"),
                "{page}"
            );
            assert!(page.contains("built 3 h ago"), "{page}");
            assert!(page.contains("clean"), "{page}");
            assert!(page.contains("Last checked 3 h ago"), "{page}");
            assert!(page.contains("Up to date"), "{page}");
            assert!(page.contains("Check now"), "{page}");
            assert!(
                page.contains("Check for updates when the launcher starts"),
                "{page}"
            );
            assert!(page.contains("git: git version 2.53.0.windows.2"), "{page}");
            assert!(page.contains("cargo: cargo 1.98.1"), "{page}");
            assert!(page.contains("dxc: C:"), "{page}");
            assert_eq!(
                page.lines().filter(|line| *line == "Build").count(),
                2,
                "the card's heading and its Build button: {page}"
            );
            assert!(!page.contains("Update & build"), "{page}");
            // Not checked yet.
            let mut state = loaded(status(0, 0, &[]), &[]);
            let page = drawn(&mut state, &mut Settings::default(), compact);
            assert!(page.contains("Not checked yet"), "{page}");
        }
    }

    #[test]
    fn an_available_update_lists_commits_tags_and_offers_update_and_build() {
        let mut state = loaded(status(34, 0, &["v1.1.0-amd", "v1.1.0"]), &[]);
        let mut settings = Settings::default();
        let page = drawn(&mut state, &mut settings, false);
        assert!(page.contains("Update available: 34 new commits"), "{page}");
        assert!(page.contains("new release v1.1.0-amd"), "{page}");
        assert!(page.contains("new release v1.1.0"), "{page}");
        assert!(page.contains("abc0234  Subject number 0"), "{page}");
        assert!(page.contains("Update & build"), "{page}");
        assert!(!page.contains("local changes"), "{page}");
        assert_eq!(state.badge(&settings).as_deref(), Some("v1.1.0-amd"));
        // A check running: the spinner text, and the button stays.
        let (_tx, rx) = channel();
        state.checking = Some(rx);
        let page = drawn(&mut state, &mut settings, false);
        assert!(page.contains("Checking…"), "{page}");
    }

    #[test]
    fn local_changes_and_local_commits_show_a_refusal_instead_of_a_button() {
        // Local changes.
        let mut state = loaded(
            status(3, 0, &[]),
            &["crates/larp-gpu/src/a.rs", "notes.txt"],
        );
        let page = drawn(&mut state, &mut Settings::default(), false);
        assert!(
            page.contains("local changes: crates/larp-gpu/src/a.rs, notes.txt"),
            "{page}"
        );
        assert!(
            page.contains("larp's folder has local changes: crates/larp-gpu/src/a.rs, notes.txt"),
            "the refusal in place of the button: {page}"
        );
        assert!(!page.contains("Update & build"), "{page}");
        // Local commits.
        let mut state = loaded(status(3, 2, &[]), &[]);
        let page = drawn(&mut state, &mut Settings::default(), false);
        assert!(
            page.contains("Your copy has 2 local commits; updates are paused"),
            "{page}"
        );
        assert!(
            page.contains("larp's folder has 2 local commits upstream does not"),
            "{page}"
        );
        assert!(!page.contains("Update & build"), "{page}");
        // larp running.
        let mut state = loaded(status(3, 0, &[]), &[]);
        state.larp_running = true;
        let page = drawn(&mut state, &mut Settings::default(), false);
        assert!(
            page.contains("larp is running; close the game first"),
            "{page}"
        );
        // A missing tool.
        let mut state = loaded(status(3, 0, &[]), &[]);
        state.tools = Some(tools(false));
        let page = drawn(&mut state, &mut Settings::default(), false);
        assert!(page.contains("dxc: missing"), "{page}");
        assert!(page.contains("missing tools — dxc: no dxc.exe"), "{page}");
    }

    #[test]
    fn a_running_build_shows_its_step_its_log_and_cancel() {
        let mut state = loaded(status(34, 0, &["v1.1.0-amd"]), &[]);
        state.run_state = Some(RunState::Running {
            step: 2,
            total: 2,
            label: "Build larp".into(),
        });
        state.log = vec![
            "== step 1/2: Update the source".into(),
            "Updating 88f6950..f0d4e50".into(),
            "== step 2/2: Build larp".into(),
            "   Compiling larp-core v1.1.0".into(),
        ];
        for compact in [false, true] {
            let page = drawn(&mut state, &mut Settings::default(), compact);
            assert!(page.contains("Step 2 of 2: Build larp"), "{page}");
            assert!(page.contains("   Compiling larp-core v1.1.0"), "{page}");
            assert!(page.contains("Cancel"), "{page}");
            assert!(
                !page.contains("Update & build"),
                "no second run while one runs: {page}"
            );
        }
    }

    #[test]
    fn a_failed_run_shows_the_step_the_code_the_last_lines_and_the_log() {
        let mut state = loaded(status(34, 0, &[]), &[]);
        state.run_state = Some(RunState::Failed {
            step: 2,
            label: "Build larp".into(),
            code: Some(101),
            tail: vec![
                "error[E0308]: mismatched types".into(),
                "error: could not compile `larp`".into(),
            ],
        });
        state.log_path = Some(PathBuf::from(
            r"C:\Users\x\Documents\larp-launcher\logs\update-20261205-150000.log",
        ));
        let page = drawn(&mut state, &mut Settings::default(), false);
        assert!(page.contains("Failed at Build larp (exit 101)"), "{page}");
        assert!(page.contains("error: could not compile `larp`"), "{page}");
        assert!(page.contains("update-20261205-150000.log"), "{page}");
        assert!(page.contains("Open log folder"), "{page}");
        assert!(
            page.contains("Update & build"),
            "a retry is offered: {page}"
        );
    }

    #[test]
    fn a_successful_run_reports_the_build_and_missing_runtime_files() {
        let verification = |missing: &[&str]| Verification {
            exe_newer: true,
            exe_built: Some(SystemTime::now()),
            missing_runtime: missing.iter().map(|m| m.to_string()).collect(),
        };
        let mut state = loaded(status(0, 0, &[]), &[]);
        state.run_state = Some(RunState::Succeeded(verification(&[])));
        let page = drawn(&mut state, &mut Settings::default(), false);
        assert!(
            page.contains("larp updated and built — larp.exe built just now"),
            "{page}"
        );
        assert!(
            page.contains(
                "The next game start may recompile shaders if larp's shader translator changed."
            ),
            "{page}"
        );
        assert!(!page.contains("Missing beside larp.exe"), "{page}");
        // A runtime file that went missing is called out.
        state.run_state = Some(RunState::Succeeded(verification(&["SDL3.dll", "fsr"])));
        let page = drawn(&mut state, &mut Settings::default(), false);
        assert!(
            page.contains("Missing beside larp.exe after the update: SDL3.dll, fsr"),
            "{page}"
        );
        // Cancelled.
        state.run_state = Some(RunState::Cancelled);
        let page = drawn(&mut state, &mut Settings::default(), false);
        assert!(page.contains("Cancelled"), "{page}");
    }

    #[test]
    fn cancelling_the_state_kills_a_running_update_and_its_tree() {
        // What the exit path does: the run's process tree is killed.
        let dir = tempfile::tempdir().expect("a temp dir");
        let step = update::Step {
            label: "Slow".into(),
            program: "ping".into(),
            args: vec!["-n".into(), "30".into(), "127.0.0.1".into()],
            dir: dir.path().to_path_buf(),
        };
        let mut state = SetupState {
            run: Some(RunGuard(UpdateRun::start(dir.path(), vec![step], None))),
            ..Default::default()
        };
        // Let the child start, then cancel and see the run end quickly.
        std::thread::sleep(Duration::from_millis(500));
        let began = Instant::now();
        state.cancel_run();
        let run = &mut state.run.as_mut().expect("the run").0;
        assert!(run.wait(Duration::from_secs(10)), "the run did not end");
        assert!(began.elapsed() < Duration::from_secs(10));
        assert_eq!(run.state(), RunState::Cancelled);
        // Dropping a state with a finished (or no) run is harmless.
        drop(state);
        drop(SetupState::default());
    }

    #[test]
    fn larps_releases_are_checked_at_every_start_unless_turned_off() {
        // No six-hour wait: a start with a fresh last-check time still checks.
        assert!(should_check_releases_at_start(true, true, false));
        // Not before the GPU scan, not twice in a run, not when switched off.
        assert!(!should_check_releases_at_start(true, false, false));
        assert!(!should_check_releases_at_start(true, true, true));
        assert!(!should_check_releases_at_start(false, true, false));
    }
}
