//! larp's one-time NVIDIA driver step: the driver's shader heap has to be
//! raised for larp.exe (a profile named "Larp (shader heap)"), or the game can
//! lose the device (0x887A0005). It is larp's own business, not the
//! launcher's: it is asked for at larp's first launch on an NVIDIA card, and
//! can be done any time from larp's Setup tab.
//!
//! larp does the work: `larp.exe nv-profile` prints the state (no admin) and
//! `larp.exe nv-profile --mb 1024|2048` writes the profile (admin). The
//! launcher is never elevated; only that one command is, through the "runas"
//! verb. No drawing here.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

/// How long a launch waits for the status to come back before it goes on as
/// if the status were unknown.
pub const WAIT_LIMIT: Duration = Duration::from_secs(10);

/// 8 GiB: a card with this much video memory or less gets the smaller heap.
const SMALL_CARD_BYTES: u64 = 8 * 1024 * 1024 * 1024;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// `HRESULT_FROM_WIN32(ERROR_CANCELLED)`: what the shell gives when the user
/// says no to the permission prompt.
const HRESULT_CANCELLED: i32 = 0x8007_04C7_u32 as i32;
/// `ERROR_CANCELLED`.
const ERROR_CANCELLED: i32 = 1223;

// ---------------------------------------------------------------------------
// The status.

/// What `larp.exe nv-profile` says about this PC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// larp.exe is in a profile whose shader heap is this many MiB (1024 or
    /// more).
    Set(u32),
    /// No profile, or one with a smaller heap: the driver's 512 MiB.
    NotSet,
    /// No NVIDIA driver on this PC: nothing to do.
    NotNvidia,
    /// Anything else (the text it printed).
    Unknown(String),
}

/// The MiB a `shader heap N MiB` phrase names.
fn heap_mib(line: &str) -> Option<u32> {
    let at = line.find("shader heap ")? + "shader heap ".len();
    let digits: String = line[at..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    let rest = line[at + digits.len()..].trim_start();
    if !rest.starts_with("MiB") {
        return None;
    }
    digits.parse().ok()
}

/// Reads the output of `larp.exe nv-profile` (`success`: it exited with 0).
pub fn parse_status(success: bool, text: &str) -> Status {
    if !success {
        let lower = text.to_lowercase();
        if lower.contains("nvapi64.dll is not on this pc")
            || lower.contains("nvapi_initialize failed")
        {
            return Status::NotNvidia;
        }
        return Status::Unknown(text.trim().to_string());
    }
    // One line per exe; larp.exe's own first.
    let mut lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| line.contains("shader heap"))
        .collect();
    lines.sort_by_key(|line| !line.to_lowercase().starts_with("larp.exe"));
    for line in lines {
        if line.contains("shader heap not set") {
            return Status::NotSet;
        }
        if let Some(mib) = heap_mib(line) {
            return if mib >= 1024 {
                Status::Set(mib)
            } else {
                Status::NotSet
            };
        }
    }
    Status::Unknown(text.trim().to_string())
}

/// The heap to ask for: 1024 MiB for a card with 8 GiB of video memory or
/// less, else 2048.
pub fn choose_mb(dedicated_vram_bytes: u64) -> u32 {
    if dedicated_vram_bytes <= SMALL_CARD_BYTES {
        1024
    } else {
        2048
    }
}

/// Runs `larp.exe nv-profile` (hidden, read-only: it only asks the driver).
pub fn run_status(exe: &Path) -> Status {
    let mut command = Command::new(exe);
    command
        .arg("nv-profile")
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    if let Some(dir) = exe.parent() {
        command.current_dir(dir);
    }
    match command.output() {
        Ok(output) => {
            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
            text.push('\n');
            text.push_str(&String::from_utf8_lossy(&output.stderr));
            parse_status(output.status.success(), &text)
        }
        Err(error) => Status::Unknown(format!("could not run larp.exe: {error}")),
    }
}

// ---------------------------------------------------------------------------
// Setting it (the one elevated step).

/// How an attempt to set it up ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetResult {
    /// The profile now has this heap.
    Done(u32),
    /// The user said no to Windows' permission prompt.
    Declined,
    /// It did not work (why).
    Failed(String),
}

impl SetResult {
    /// The line the pop-up and the Setup tab show.
    pub fn message(&self) -> String {
        match self {
            SetResult::Done(mib) => format!("Done: shader heap set to {mib} MiB"),
            SetResult::Declined => "Not set up: Windows permission was declined".to_string(),
            SetResult::Failed(why) => format!("Could not set it up: {why}"),
        }
    }
}

/// Whether a failed `ShellExecuteExW` is the user declining: `code` is its
/// HRESULT or the Win32 error.
pub fn is_declined(code: i32) -> bool {
    code == HRESULT_CANCELLED || code == ERROR_CANCELLED
}

/// Runs `exe` with `args` elevated (the "runas" verb: Windows asks for
/// permission), hidden, and waits for it. `Ok(exit code)`; the error is
/// [`SetResult::Declined`] or [`SetResult::Failed`].
pub fn run_elevated_args(exe: &Path, args: &[&str]) -> Result<u32, SetResult> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
    use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::core::PCWSTR;

    let wide = |text: &std::ffi::OsStr| -> Vec<u16> { text.encode_wide().chain(Some(0)).collect() };
    let verb = wide("runas".as_ref());
    let file = wide(exe.as_os_str());
    let joined = args.join(" ");
    let params = wide(joined.as_ref());
    let dir = exe.parent().map(|dir| wide(dir.as_os_str()));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        lpDirectory: dir
            .as_ref()
            .map_or(PCWSTR::null(), |dir| PCWSTR(dir.as_ptr())),
        nShow: 0, // SW_HIDE
        ..Default::default()
    };
    // SAFETY: `info` and the strings it points to outlive the call; the
    // process handle it returns is waited on and closed here.
    unsafe {
        if let Err(error) = ShellExecuteExW(&mut info) {
            let code = error.code().0;
            return Err(if is_declined(code) {
                SetResult::Declined
            } else {
                SetResult::Failed(format!("Windows could not start it ({error})"))
            });
        }
        if info.hProcess.is_invalid() {
            return Err(SetResult::Failed(
                "Windows gave no process to wait for".to_string(),
            ));
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 0u32;
        let got = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        match got {
            Ok(()) => Ok(code),
            Err(error) => Err(SetResult::Failed(format!("no exit code ({error})"))),
        }
    }
}

/// Runs `larp.exe nv-profile --mb <mb>` elevated (the "runas" verb: Windows
/// asks for permission), hidden, and waits for it. `Ok(exit code)`; the
/// error is [`SetResult::Declined`] or [`SetResult::Failed`].
fn run_elevated(exe: &Path, mb: u32) -> Result<u32, SetResult> {
    let mb_text = mb.to_string();
    run_elevated_args(exe, &["nv-profile", "--mb", &mb_text])
}

/// Sets it up and checks the result: the elevated command, then the status
/// again. Returns how it ended and the status read afterwards.
fn set_and_check(exe: &Path, mb: u32) -> (SetResult, Option<Status>) {
    match run_elevated(exe, mb) {
        Err(result) => (result, None),
        Ok(0) => {
            let status = run_status(exe);
            match &status {
                Status::Set(mib) => (SetResult::Done(*mib), Some(status)),
                other => (
                    SetResult::Failed(format!("the driver profile still reads {other:?}")),
                    Some(status),
                ),
            }
        }
        Ok(code) => (
            SetResult::Failed(format!("larp.exe nv-profile exited with code {code}")),
            None,
        ),
    }
}

// ---------------------------------------------------------------------------
// What the window keeps.

/// larp's NVIDIA step as the window sees it: the status (checked on a
/// thread, so it is ready by the time LAUNCH is pressed) and a running
/// attempt to set it.
#[derive(Default)]
pub struct NvState {
    /// The last status read; `None` until it is.
    pub status: Option<Status>,
    checking: Option<Receiver<Status>>,
    setting: Option<Receiver<(SetResult, Option<Status>)>>,
    /// The larp.exe the status is (being) read for.
    exe: Option<PathBuf>,
    /// The result of an attempt that ended, until someone takes it.
    result: Option<SetResult>,
    /// The last attempt's result, kept for the Setup tab's line.
    pub last_result: Option<SetResult>,
}

impl NvState {
    /// A status check is running.
    pub fn checking(&self) -> bool {
        self.checking.is_some()
    }

    /// An attempt to set it up is running (Windows may be asking).
    pub fn setting(&self) -> bool {
        self.setting.is_some()
    }

    /// Tests that draw the page with a fake larp.exe: pretends the status is
    /// being read for `exe`, so nothing runs the fake file (Windows raises a
    /// "16-bit application" dialog for a file that is not a real program).
    #[cfg(test)]
    pub fn pretend_reading(&mut self, exe: Option<PathBuf>) {
        if self.exe.is_none() {
            self.exe = exe;
        }
        if self.status.is_none() && self.checking.is_none() {
            let (sender, receiver) = channel();
            // Never dropped, so the read never "ends".
            std::mem::forget(sender);
            self.checking = Some(receiver);
        }
    }

    /// Forgets the status (a new larp was installed): it is read again.
    pub fn invalidate(&mut self) {
        self.status = None;
        self.exe = None;
        self.checking = None;
    }

    /// Reads the status for `exe` on a thread, unless it is known or on its
    /// way.
    pub fn request(&mut self, exe: &Path) {
        if self.status.is_some() || self.checking.is_some() {
            return;
        }
        self.exe = Some(exe.to_path_buf());
        let (tx, rx) = channel();
        let exe = exe.to_path_buf();
        std::thread::spawn(move || {
            let _ = tx.send(run_status(&exe));
        });
        self.checking = Some(rx);
    }

    /// Once a frame: `exe` is the larp.exe on an NVIDIA PC (`None` on any
    /// other, which clears everything). Starts the first read, reads again
    /// when larp.exe changed, and collects what finished.
    pub fn tick(&mut self, exe: Option<&Path>) {
        match exe {
            None => {
                *self = NvState::default();
                return;
            }
            Some(exe) if self.exe.as_deref() != Some(exe) && self.setting.is_none() => {
                self.invalidate();
                self.request(exe);
            }
            Some(exe) => self.request(exe),
        }
        if let Some(rx) = &self.checking {
            match rx.try_recv() {
                Ok(status) => {
                    self.status = Some(status);
                    self.checking = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.checking = None,
            }
        }
        if let Some(rx) = &self.setting {
            match rx.try_recv() {
                Ok((result, status)) => {
                    if status.is_some() {
                        self.status = status;
                    } else if result == SetResult::Declined {
                        // Nothing changed: the status stands.
                    }
                    self.last_result = Some(result.clone());
                    self.result = Some(result);
                    self.setting = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.setting = None,
            }
        }
    }

    /// Asks Windows for permission and sets the profile up (on a thread).
    pub fn start_set(&mut self, exe: &Path, mb: u32) {
        if self.setting.is_some() {
            return;
        }
        self.result = None;
        self.last_result = None;
        let (tx, rx) = channel();
        let exe = exe.to_path_buf();
        std::thread::spawn(move || {
            let _ = tx.send(set_and_check(&exe, mb));
        });
        self.setting = Some(rx);
    }

    /// The result of an attempt that has just ended, once.
    pub fn take_result(&mut self) -> Option<SetResult> {
        self.result.take()
    }
}

// ---------------------------------------------------------------------------
// The first-launch gate.

/// What the launch does before it starts the game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Nothing to ask: launch.
    Go,
    /// The status is on its way: wait for it.
    Wait,
    /// Ask for the setup first.
    Ask,
}

/// Whether the launch asks for the setup: only on an NVIDIA card, with larp
/// resolved, not told "don't ask again", and with the status NotSet. A status
/// that is Set, NotNvidia or Unknown goes on as usual; one that is not read yet
/// is waited for (while a check runs).
pub fn decide(
    nvidia: bool,
    has_larp: bool,
    dont_ask: bool,
    status: Option<&Status>,
    checking: bool,
) -> Decision {
    if !nvidia || !has_larp || dont_ask {
        return Decision::Go;
    }
    match status {
        Some(Status::NotSet) => Decision::Ask,
        Some(_) => Decision::Go,
        None if checking => Decision::Wait,
        None => Decision::Go,
    }
}

/// The buttons of the gate's pop-up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    SetUpNow,
    NotNow,
    DontAskAgain,
    LaunchAnyway,
    Cancel,
}

/// Where the gate is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Waiting for the status.
    Waiting { since: Instant },
    /// Asking.
    Asking,
    /// Windows' permission prompt is up / the command runs.
    Setting,
    /// The attempt failed or was declined (the message).
    Failed(String),
}

/// What the gate asks of the launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// The pop-up stays.
    Pending,
    /// Go on with the launch.
    Launch,
    /// The launch is dropped.
    Cancel,
}

/// What pressing a button asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Nothing,
    /// Start the elevated step.
    StartSet,
    /// Go on with the launch.
    Launch,
    /// Drop the launch.
    Cancel,
    /// Go on, and the setting `larp_nv_profile_dont_ask` changed (save it).
    LaunchAndSave,
}

/// The pop-up in front of a launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchGate {
    pub step: Step,
}

impl LaunchGate {
    /// The gate for a decision; `None`: nothing in the way.
    pub fn begin(decision: Decision, now: Instant) -> Option<LaunchGate> {
        match decision {
            Decision::Go => None,
            Decision::Wait => Some(LaunchGate {
                step: Step::Waiting { since: now },
            }),
            Decision::Ask => Some(LaunchGate { step: Step::Asking }),
        }
    }

    /// Once a frame: `decision` is what the status says now, `finished` the
    /// result of an attempt that just ended.
    pub fn advance(
        &mut self,
        decision: Decision,
        finished: Option<SetResult>,
        now: Instant,
    ) -> Progress {
        match &self.step {
            Step::Waiting { since } => match decision {
                Decision::Go => Progress::Launch,
                Decision::Ask => {
                    self.step = Step::Asking;
                    Progress::Pending
                }
                Decision::Wait if now.duration_since(*since) >= WAIT_LIMIT => {
                    // Treated as unknown: launch normally.
                    Progress::Launch
                }
                Decision::Wait => Progress::Pending,
            },
            Step::Setting => match finished {
                Some(SetResult::Done(_)) => Progress::Launch,
                Some(other) => {
                    self.step = Step::Failed(other.message());
                    Progress::Pending
                }
                None => Progress::Pending,
            },
            Step::Asking | Step::Failed(_) => Progress::Pending,
        }
    }

    /// A button was pressed; `dont_ask` is the setting to change.
    pub fn press(&mut self, button: Button, dont_ask: &mut bool) -> Press {
        match (&self.step, button) {
            (Step::Asking, Button::SetUpNow) => {
                self.step = Step::Setting;
                Press::StartSet
            }
            (Step::Asking, Button::NotNow) => Press::Launch,
            (Step::Asking, Button::DontAskAgain) => {
                *dont_ask = true;
                Press::LaunchAndSave
            }
            (Step::Failed(_), Button::LaunchAnyway) => Press::Launch,
            (Step::Failed(_), Button::Cancel) => Press::Cancel,
            _ => Press::Nothing,
        }
    }
}

/// The pop-up's body.
pub fn ask_body(mb: u32) -> String {
    format!(
        "Before the first launch, larp needs NVIDIA's shader heap raised to {mb} MiB to avoid device-lost crashes (0x887A0005). Windows will ask for administrator permission once; the launcher and the game keep running normally."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SET: &str =
        "larp.exe: profile \"Larp (shader heap)\", shader heap 2048 MiB (0x80000000)\n";
    const NOT_SET: &str = "larp.exe: in no profile, shader heap not set (the driver's 512 MiB)\n";

    #[test]
    fn the_status_is_read_from_what_nv_profile_prints() {
        // Set: the profile and its heap.
        assert_eq!(parse_status(true, SET), Status::Set(2048));
        assert_eq!(
            parse_status(
                true,
                "larp.exe: profile \"x\", shader heap 1024 MiB (0x40000000)"
            ),
            Status::Set(1024)
        );
        // Not set: no profile.
        assert_eq!(parse_status(true, NOT_SET), Status::NotSet);
        // A profile whose heap is below 1024 is as good as not set.
        assert_eq!(
            parse_status(
                true,
                "larp.exe: profile \"x\", shader heap 512 MiB (0x20000000)"
            ),
            Status::NotSet
        );
        // No NVIDIA driver: the command fails with one of its two messages.
        assert_eq!(
            parse_status(
                false,
                "nvapi64.dll is not on this PC: no NVIDIA driver, nothing to do"
            ),
            Status::NotNvidia
        );
        assert_eq!(
            parse_status(false, "NvAPI_Initialize failed (-6)"),
            Status::NotNvidia
        );
        // Anything else is unknown, with its text.
        assert_eq!(
            parse_status(false, "something odd happened\n"),
            Status::Unknown("something odd happened".to_string())
        );
        assert_eq!(
            parse_status(true, "no such line here"),
            Status::Unknown("no such line here".to_string())
        );
        assert_eq!(parse_status(true, ""), Status::Unknown(String::new()));
        // larp.exe's line is the one that counts when there are others.
        let two = format!("other.exe: in no profile, shader heap not set (512)\n{SET}");
        assert_eq!(parse_status(true, &two), Status::Set(2048));
        // The two messages only mean "not NVIDIA" when the command failed.
        assert_eq!(
            parse_status(true, "nvapi64.dll is not on this PC"),
            Status::Unknown("nvapi64.dll is not on this PC".to_string())
        );
    }

    #[test]
    fn the_heap_is_1024_for_8_gib_cards_and_2048_above() {
        let gib = 1024u64 * 1024 * 1024;
        assert_eq!(choose_mb(8 * gib), 1024);
        assert_eq!(choose_mb(6 * gib), 1024);
        assert_eq!(choose_mb(8 * gib + 1), 2048);
        assert_eq!(choose_mb(12 * gib), 2048);
        assert_eq!(choose_mb(16 * gib), 2048);
        assert_eq!(choose_mb(0), 1024);
    }

    #[test]
    fn a_declined_permission_prompt_is_recognised_and_worded_calmly() {
        assert!(
            is_declined(0x8007_04C7_u32 as i32),
            "HRESULT_FROM_WIN32(ERROR_CANCELLED)"
        );
        assert!(is_declined(1223), "ERROR_CANCELLED");
        assert!(!is_declined(5), "access denied is not a decline");
        assert!(!is_declined(0));
        assert_eq!(
            SetResult::Declined.message(),
            "Not set up: Windows permission was declined"
        );
        assert_eq!(
            SetResult::Done(2048).message(),
            "Done: shader heap set to 2048 MiB"
        );
        assert_eq!(
            SetResult::Failed("exit 3".into()).message(),
            "Could not set it up: exit 3"
        );
    }

    #[test]
    fn the_launch_asks_only_on_nvidia_with_larp_and_a_status_that_is_not_set() {
        let ask = |nvidia, larp, dont, status: Option<&Status>, checking| {
            decide(nvidia, larp, dont, status, checking)
        };
        assert_eq!(
            ask(true, true, false, Some(&Status::NotSet), false),
            Decision::Ask
        );
        // Set, no NVIDIA driver, unknown: launch as usual.
        assert_eq!(
            ask(true, true, false, Some(&Status::Set(2048)), false),
            Decision::Go
        );
        assert_eq!(
            ask(true, true, false, Some(&Status::NotNvidia), false),
            Decision::Go
        );
        assert_eq!(
            ask(true, true, false, Some(&Status::Unknown("x".into())), false),
            Decision::Go
        );
        // AMD and Intel never see it, whatever the status.
        assert_eq!(
            ask(false, true, false, Some(&Status::NotSet), false),
            Decision::Go
        );
        // No larp resolved, or "don't ask again": no prompt.
        assert_eq!(
            ask(true, false, false, Some(&Status::NotSet), false),
            Decision::Go
        );
        assert_eq!(
            ask(true, true, true, Some(&Status::NotSet), false),
            Decision::Go
        );
        // Not read yet: wait while a check runs, else go.
        assert_eq!(ask(true, true, false, None, true), Decision::Wait);
        assert_eq!(ask(true, true, false, None, false), Decision::Go);
        assert_eq!(ask(false, true, false, None, true), Decision::Go);
    }

    #[test]
    fn the_gate_waits_for_the_status_then_asks_or_goes() {
        let t0 = Instant::now();
        assert!(LaunchGate::begin(Decision::Go, t0).is_none());
        let mut gate = LaunchGate::begin(Decision::Wait, t0).expect("a gate");
        assert!(matches!(gate.step, Step::Waiting { .. }));
        // Still waiting.
        assert_eq!(
            gate.advance(Decision::Wait, None, t0 + Duration::from_secs(2)),
            Progress::Pending
        );
        // The status arrived: not set -> the question.
        assert_eq!(
            gate.advance(Decision::Ask, None, t0 + Duration::from_secs(3)),
            Progress::Pending
        );
        assert_eq!(gate.step, Step::Asking);
        // Or the status says there is nothing to do: launch.
        let mut gate = LaunchGate::begin(Decision::Wait, t0).expect("a gate");
        assert_eq!(
            gate.advance(Decision::Go, None, t0 + Duration::from_secs(1)),
            Progress::Launch
        );
        // A status that never comes: after ten seconds the launch goes on.
        let mut gate = LaunchGate::begin(Decision::Wait, t0).expect("a gate");
        assert_eq!(
            gate.advance(Decision::Wait, None, t0 + Duration::from_secs(9)),
            Progress::Pending
        );
        assert_eq!(
            gate.advance(Decision::Wait, None, t0 + WAIT_LIMIT),
            Progress::Launch
        );
        assert_eq!(
            LaunchGate::begin(Decision::Ask, t0).expect("a gate").step,
            Step::Asking
        );
    }

    #[test]
    fn the_three_buttons_do_what_they_say() {
        let t0 = Instant::now();
        let mut dont = false;
        // Set up now: the elevated step runs; success goes straight on.
        let mut gate = LaunchGate::begin(Decision::Ask, t0).expect("a gate");
        assert_eq!(gate.press(Button::SetUpNow, &mut dont), Press::StartSet);
        assert_eq!(gate.step, Step::Setting);
        assert_eq!(
            gate.advance(Decision::Ask, None, t0),
            Progress::Pending,
            "still setting"
        );
        assert_eq!(
            gate.advance(Decision::Go, Some(SetResult::Done(2048)), t0),
            Progress::Launch
        );
        assert!(!dont);
        // Not now: launch without it, and nothing is remembered.
        let mut gate = LaunchGate::begin(Decision::Ask, t0).expect("a gate");
        assert_eq!(gate.press(Button::NotNow, &mut dont), Press::Launch);
        assert!(!dont, "asked again at the next launch");
        // Don't ask again: remembered, then launch.
        let mut gate = LaunchGate::begin(Decision::Ask, t0).expect("a gate");
        assert_eq!(
            gate.press(Button::DontAskAgain, &mut dont),
            Press::LaunchAndSave
        );
        assert!(dont);
        // Buttons of other steps do nothing.
        let mut gate = LaunchGate::begin(Decision::Ask, t0).expect("a gate");
        assert_eq!(gate.press(Button::LaunchAnyway, &mut dont), Press::Nothing);
        assert_eq!(gate.press(Button::Cancel, &mut dont), Press::Nothing);
    }

    #[test]
    fn a_declined_or_failed_setup_offers_launch_anyway_or_cancel() {
        let t0 = Instant::now();
        let mut dont = false;
        for result in [
            SetResult::Declined,
            SetResult::Failed("larp.exe nv-profile exited with code 1".into()),
        ] {
            let message = result.message();
            let mut gate = LaunchGate::begin(Decision::Ask, t0).expect("a gate");
            gate.press(Button::SetUpNow, &mut dont);
            assert_eq!(
                gate.advance(Decision::Ask, Some(result), t0),
                Progress::Pending
            );
            assert_eq!(gate.step, Step::Failed(message));
            assert_eq!(gate.press(Button::LaunchAnyway, &mut dont), Press::Launch);
        }
        let mut gate = LaunchGate::begin(Decision::Ask, t0).expect("a gate");
        gate.press(Button::SetUpNow, &mut dont);
        gate.advance(Decision::Ask, Some(SetResult::Declined), t0);
        assert_eq!(gate.press(Button::Cancel, &mut dont), Press::Cancel);
        assert!(!dont);
    }

    #[test]
    fn the_question_names_the_heap_and_the_crash() {
        let text = ask_body(2048);
        assert!(text.starts_with(
            "Before the first launch, larp needs NVIDIA's shader heap raised to 2048 MiB"
        ));
        assert!(text.contains("0x887A0005"));
        assert!(text.contains("Windows will ask for administrator permission once"));
        assert!(ask_body(1024).contains("1024 MiB"));
    }

    #[test]
    fn the_state_clears_off_nvidia_and_reads_the_status_on_a_thread() {
        // Not NVIDIA (no larp.exe given): nothing is read, nothing kept.
        let mut state = NvState {
            status: Some(Status::NotSet),
            ..Default::default()
        };
        state.tick(None);
        assert!(state.status.is_none() && !state.checking());
        // A larp.exe that is missing cannot run: the check ends as Unknown,
        // on a thread. (A file that is not a real program is not written: it
        // would raise a "16-bit application" dialog on a desktop.)
        let dir = tempfile::tempdir().expect("a temp dir");
        let exe = dir.path().join("larp.exe");
        state.tick(Some(&exe));
        assert!(state.checking(), "the check was started");
        let deadline = Instant::now() + Duration::from_secs(20);
        while state.status.is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            state.tick(Some(&exe));
        }
        assert!(
            matches!(state.status, Some(Status::Unknown(_))),
            "{:?}",
            state.status
        );
        assert!(!state.checking());
        // A new larp invalidates it.
        state.invalidate();
        assert!(state.status.is_none());
    }
}
