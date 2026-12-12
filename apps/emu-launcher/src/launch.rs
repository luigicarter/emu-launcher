//! The launch pipeline: the command a game is started with, the process
//! that runs it, its log file, and the survival window of a close-on-launch
//! launch. What a launch consists of is each emulator's own business
//! ([`larp`] for larp.exe).

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use windows::Win32::System::SystemInformation::GetLocalTime;

pub mod larp;
pub mod port;
pub mod vodka;

/// The command to start: a program, its arguments, the working directory
/// and the environment, in apply order (later wins).
pub struct LaunchSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    /// Variables the child must not have, even when this process has them
    /// (the user's "off" flags). Never also in `env`.
    pub env_remove: Vec<String>,
    /// Lines the launcher writes at the top of the launch log (the flags the
    /// user set, for bug reports).
    pub log_header: Vec<String>,
}

/// A timestamped log line: seconds since the launch began.
fn stamp(elapsed: Duration, line: &str) -> String {
    format!("[{:7.1}s] {}", elapsed.as_secs_f64(), line)
}

/// How many `launch-*.log` files the logs folder keeps.
const LOG_KEEP: usize = 10;

/// How long a close-on-launch window waits to see whether the launch
/// survives before it lets go of the child and closes.
pub const SURVIVAL_WINDOW: Duration = Duration::from_secs(10);

/// Process-creation flags of every launch: a console of its own that has no
/// window (`CREATE_NO_WINDOW`) and its own process group
/// (`CREATE_NEW_PROCESS_GROUP`).
///
/// The hidden console is the child's, not ours, so nothing that happens to
/// the launcher — closing its window, Ctrl+C in its console — reaches the
/// child. And because the child has a console, the console programs it
/// starts inherit that one instead of each opening a window of their own.
/// (`DETACHED_PROCESS` is deliberately not used: a child without any console
/// makes every console program it starts open a new visible window — a
/// relaunch of larp itself, a `ping` in a test.)
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// Where a launched child's stdout and stderr go.
enum Streams {
    /// Nowhere.
    Null,
    /// One log file: two handles to the same file (one `try_clone` of the
    /// other, so they share a position and the lines interleave in order).
    Log(File, File),
}

/// The command a launch runs. No pipe of ours is ever given to the child,
/// so nothing it does depends on the launcher staying alive: its output
/// goes to a file (or nowhere), and it runs on a hidden console of its own
/// in its own process group (see [`CREATE_NO_WINDOW`]).
fn build_command(spec: &LaunchSpec, streams: Streams) -> anyhow::Result<Command> {
    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .stdin(Stdio::null());
    match streams {
        Streams::Null => {
            command.stdout(Stdio::null()).stderr(Stdio::null());
        }
        Streams::Log(out, err) => {
            command.stdout(Stdio::from(out)).stderr(Stdio::from(err));
        }
    }
    command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    for (key, value) in &spec.env {
        command.env(key, value);
    }
    for key in &spec.env_remove {
        command.env_remove(key);
    }
    Ok(command)
}

/// Starts the launch with no output kept and forgets it: no `Child` is
/// stored and nothing kills the game when the launcher ends. The launchers
/// themselves use [`spawn_logged`], which keeps the output in a log file.
pub fn start_detached(spec: &LaunchSpec) -> anyhow::Result<()> {
    // The `Child` is dropped at once: that closes our handle to it without
    // waiting on it, so this returns before the game ends.
    let _child = build_command(spec, Streams::Null)?.spawn()?;
    Ok(())
}

/// `launch-YYYYMMDD-HHMMSS` for a local time.
fn log_stem(year: u16, month: u16, day: u16, hour: u16, minute: u16, second: u16) -> String {
    format!("launch-{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

/// The stem of a log started now (local time).
fn log_stem_now() -> String {
    // SAFETY: `GetLocalTime` only fills in and returns a `SYSTEMTIME`.
    let now = unsafe { GetLocalTime() };
    log_stem(
        now.wYear,
        now.wMonth,
        now.wDay,
        now.wHour,
        now.wMinute,
        now.wSecond,
    )
}

/// Creates a new, empty `<stem>.log` in `dir` (the folder is created if it
/// is not there); when that name is taken — two launches in one second —
/// `<stem>-2.log`, `<stem>-3.log`, …
fn create_log_named(dir: &Path, stem: &str) -> std::io::Result<(PathBuf, File)> {
    std::fs::create_dir_all(dir)?;
    for n in 1..=1000u32 {
        let name = if n == 1 {
            format!("{stem}.log")
        } else {
            format!("{stem}-{n}.log")
        };
        let path = dir.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        format!("{stem}: a thousand launch logs already carry this name"),
    ))
}

/// Deletes all but the newest `keep` `launch-*.log` files in `dir`; files
/// of any other name are never touched. Errors are ignored.
fn prune_launch_logs(dir: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut logs: Vec<(SystemTime, PathBuf)> = entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("launch-") && name.ends_with(".log")
        })
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            Some((meta.modified().ok()?, entry.path()))
        })
        .collect();
    logs.sort_by(|a, b| b.cmp(a));
    for (_, path) in logs.into_iter().skip(keep) {
        let _ = std::fs::remove_file(path);
    }
}

/// A launch whose stdout and stderr go to a log file: the child, the log,
/// and when it began. Dropping it lets go of the child without killing it.
pub struct Launched {
    child: Child,
    log: PathBuf,
    began: Instant,
    /// What the program is called in messages (its file name without `.exe`).
    name: String,
}

/// What became of a launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchOutcome {
    /// Still running, and not yet for the whole survival window.
    Pending,
    /// It ended inside the window. `message` says so and names the log.
    Exited {
        code: i32,
        secs: u64,
        message: String,
    },
    /// Still running when the window is over.
    Survived,
}

impl Launched {
    /// The log file the child writes to.
    pub fn log(&self) -> &Path {
        &self.log
    }

    /// When the child was started.
    pub fn began(&self) -> Instant {
        self.began
    }

    /// Where the launch stands: it ended (with its code) → `Exited`; still
    /// running once `window` has passed → `Survived`; else `Pending`.
    pub fn outcome(&mut self, window: Duration) -> LaunchOutcome {
        match self.child.try_wait() {
            Ok(Some(status)) => {
                let code = status.code().unwrap_or(-1);
                let secs = self.began.elapsed().as_secs();
                LaunchOutcome::Exited {
                    code,
                    secs,
                    message: format!(
                        "{} exited with code {code} after {secs}s. Log: {}",
                        self.name,
                        self.log.display()
                    ),
                }
            }
            Ok(None) if self.began.elapsed() < window => LaunchOutcome::Pending,
            // Still running — or not tellable, which is as good as running.
            Ok(None) | Err(_) => LaunchOutcome::Survived,
        }
    }

    /// Ends the child (the Stop button's work, and tests').
    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Starts the launch with stdout and stderr in a new
/// `launch-YYYYMMDD-HHMMSS.log` in `logs` (older `launch-*.log` beyond the
/// newest ten are removed). The child does not depend on the launcher (its
/// own hidden console and process group, no pipe of ours): closing the
/// launcher never ends it, and its output never meets a closed pipe.
pub fn spawn_logged(spec: &LaunchSpec, logs: &Path) -> anyhow::Result<Launched> {
    let (log, mut file) = create_log_named(logs, &log_stem_now())?;
    prune_launch_logs(logs, LOG_KEEP);
    // The launcher's own first lines (best effort): the clones made below
    // share this position, so the child's output follows them.
    for line in &spec.log_header {
        let _ = writeln!(file, "emu launcher: {line}");
    }
    let spawned = file
        .try_clone()
        .map_err(anyhow::Error::from)
        .and_then(|err| build_command(spec, Streams::Log(file, err)))
        .and_then(|mut command| command.spawn().map_err(anyhow::Error::from));
    let child = match spawned {
        Ok(child) => child,
        Err(err) => {
            // Nothing ran: no empty log is left behind.
            let _ = std::fs::remove_file(&log);
            return Err(err);
        }
    };
    let name = spec
        .program
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "the program".to_string());
    Ok(Launched {
        child,
        log,
        began: Instant::now(),
        name,
    })
}

/// Follows a growing log file: each call returns the complete lines added
/// since the last one. A last line without its newline yet waits for it.
pub struct LogTail {
    path: PathBuf,
    offset: u64,
    partial: Vec<u8>,
}

impl LogTail {
    pub fn new(path: PathBuf) -> Self {
        LogTail {
            path,
            offset: 0,
            partial: Vec::new(),
        }
    }

    /// The lines added since the last call. With `finished` (the writer is
    /// gone) a last line with no newline is returned too.
    pub fn read_new(&mut self, finished: bool) -> Vec<String> {
        if let Ok(mut file) = File::open(&self.path)
            && file.seek(SeekFrom::Start(self.offset)).is_ok()
        {
            let mut fresh = Vec::new();
            let _ = file.read_to_end(&mut fresh);
            self.offset += fresh.len() as u64;
            self.partial.extend_from_slice(&fresh);
        }
        let mut lines = Vec::new();
        let mut start = 0;
        while let Some(at) = self.partial[start..].iter().position(|&byte| byte == b'\n') {
            lines.push(decode_line(&self.partial[start..start + at]));
            start += at + 1;
        }
        self.partial.drain(..start);
        if finished && !self.partial.is_empty() {
            lines.push(decode_line(&std::mem::take(&mut self.partial)));
        }
        lines
    }
}

/// One log line from its bytes: lossy UTF-8, without a trailing `\r`.
fn decode_line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .trim_end_matches('\r')
        .to_string()
}

/// The last `max_lines` lines of a log file (the last 256 KiB of it at
/// most), for showing why a launch ended. Empty when it cannot be read.
pub fn read_log_tail(path: &Path, max_lines: usize) -> Vec<String> {
    const WINDOW: u64 = 256 * 1024;
    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    let len = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    let from = len.saturating_sub(WINDOW);
    if file.seek(SeekFrom::Start(from)).is_err() {
        return Vec::new();
    }
    let mut bytes = Vec::new();
    let _ = file.read_to_end(&mut bytes);
    let text = String::from_utf8_lossy(&bytes);
    let mut lines: Vec<&str> = text.lines().collect();
    if from > 0 && !lines.is_empty() {
        // The read began in the middle of a line.
        lines.remove(0);
    }
    let skip = lines.len().saturating_sub(max_lines);
    lines[skip..].iter().map(|line| line.to_string()).collect()
}

/// The running launch: the child, its start time, and its log file, which
/// [`Self::take_new_lines`] follows. The child's output goes to that file
/// (never a pipe), so closing the launcher does not end the game.
pub struct Runner {
    child: Option<Child>,
    began: Option<Instant>,
    /// (exit code, seconds it ran) once the child is gone.
    exited: Option<(i32, u64)>,
    /// The runner's own lines (the launch header), not yet taken.
    notes: Vec<String>,
    /// The log file being followed.
    tail: Option<LogTail>,
}

impl Default for Runner {
    fn default() -> Self {
        Self::new()
    }
}

impl Runner {
    pub fn new() -> Self {
        Runner {
            child: None,
            began: None,
            exited: None,
            notes: Vec::new(),
            tail: None,
        }
    }

    /// Starts the launch with its log in `logs`: the spec's environment is
    /// applied on top of this process's own (so the user's `LARP_*` pass
    /// through), and stdout and stderr go to the log file ([`spawn_logged`]),
    /// which [`Self::take_new_lines`] follows.
    pub fn start_in(&mut self, spec: &LaunchSpec, logs: &Path) -> anyhow::Result<()> {
        self.stop();
        let Launched {
            child, log, began, ..
        } = spawn_logged(spec, logs)?;
        self.notes = vec![
            stamp(
                Duration::ZERO,
                &format!(
                    "launching {} {}",
                    spec.program.display(),
                    spec.args.join(" ")
                ),
            ),
            stamp(
                Duration::ZERO,
                &format!(
                    "cwd {} · {} env entries",
                    spec.cwd.display(),
                    spec.env.len()
                ),
            ),
            stamp(Duration::ZERO, &format!("log {}", log.display())),
        ];
        self.tail = Some(LogTail::new(log));
        self.child = Some(child);
        self.began = Some(began);
        self.exited = None;
        Ok(())
    }

    /// Whether the child is still alive; notices an exit and notes it.
    pub fn is_running(&mut self) -> bool {
        let Some(child) = self.child.as_mut() else {
            return false;
        };
        match child.try_wait() {
            Ok(Some(status)) => {
                let secs = self.began.map_or(0, |b| b.elapsed().as_secs());
                self.exited = Some((status.code().unwrap_or(-1), secs));
                self.child = None;
                false
            }
            Ok(None) => true,
            Err(_) => false,
        }
    }

    /// Kills the launch (the Stop button). Only this ends the child: closing
    /// the launcher does not.
    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(|c| c.id())
    }

    pub fn began(&self) -> Option<Instant> {
        self.began
    }

    pub fn exited(&self) -> Option<(i32, u64)> {
        self.exited
    }

    /// The log lines added since the last call: the launch header first,
    /// then what the child wrote to its log file, stamped with the time
    /// they were read.
    pub fn take_new_lines(&mut self) -> Vec<String> {
        let mut lines = std::mem::take(&mut self.notes);
        let finished = self.child.is_none() && self.exited.is_some();
        let elapsed = self.began.map_or(Duration::ZERO, |began| began.elapsed());
        if let Some(tail) = self.tail.as_mut() {
            lines.extend(
                tail.read_new(finished)
                    .into_iter()
                    .map(|line| stamp(elapsed, &line)),
            );
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `start_detached` spawns a real child and returns without holding
    /// any of its handles: the child runs and ends on its own.
    #[test]
    fn start_detached_spawns_and_lets_go() {
        // A child that lives 600 ms: the call must be back before that
        // (well under 300 ms), proving it does NOT wait on the child.
        let spec = LaunchSpec {
            program: PathBuf::from("cmd"),
            args: vec![
                "/C".into(),
                "ping".into(),
                "-n".into(),
                "2".into(),
                "127.0.0.1".into(),
                ">".into(),
                "nul".into(),
            ],
            cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            env: Vec::new(),
            env_remove: Vec::new(),
            log_header: Vec::new(),
        };
        let began = std::time::Instant::now();
        start_detached(&spec).expect("the detached child spawns and is dropped");
        let took = began.elapsed();
        assert!(
            took < std::time::Duration::from_millis(300),
            "start_detached waited for the child: {took:?}"
        );
    }

    /// A spec for a `cmd` command line, run in `dir`.
    fn cmd_spec(dir: &Path, args: &[&str]) -> LaunchSpec {
        LaunchSpec {
            program: PathBuf::from("cmd"),
            args: args.iter().map(|arg| arg.to_string()).collect(),
            cwd: dir.to_path_buf(),
            env: Vec::new(),
            env_remove: Vec::new(),
            log_header: Vec::new(),
        }
    }

    /// Log files are named by local time, never overwrite each other, and
    /// the logs folder is created.
    #[test]
    fn launch_logs_are_named_by_time_and_never_collide() {
        assert_eq!(log_stem(2026, 12, 5, 9, 4, 7), "launch-20261205-090407");
        let now = log_stem_now();
        assert_eq!(now.len(), "launch-20261205-090407".len(), "{now}");
        assert!(now.starts_with("launch-"));
        assert!(
            now[7..].chars().all(|c| c.is_ascii_digit() || c == '-'),
            "{now}"
        );
        let dir = tempfile::tempdir().expect("a temp dir");
        let logs = dir.path().join("logs");
        let (first, _a) = create_log_named(&logs, "launch-20261205-090407").expect("a log");
        let (second, _b) = create_log_named(&logs, "launch-20261205-090407").expect("a log");
        assert_eq!(first, logs.join("launch-20261205-090407.log"));
        assert_eq!(second, logs.join("launch-20261205-090407-2.log"));
        assert!(first.is_file() && second.is_file());
    }

    /// Only the newest ten `launch-*.log` files stay; nothing else in the
    /// folder is touched.
    #[test]
    fn only_the_newest_ten_launch_logs_are_kept() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        for n in 0..13u64 {
            let file = File::create(dir.path().join(format!("launch-20260101-0000{n:02}.log")))
                .expect("a log");
            file.set_modified(base + Duration::from_secs(n * 60))
                .expect("its time");
        }
        let others = [
            "notes.txt",
            "launch-1.txt",
            "other-20260101-000000.log",
            "launch-x.log.bak",
        ];
        for name in others {
            let file = File::create(dir.path().join(name)).expect("another file");
            file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1))
                .expect("an old time");
        }
        prune_launch_logs(dir.path(), LOG_KEEP);
        let mut left: Vec<String> = std::fs::read_dir(dir.path())
            .expect("the folder")
            .map(|entry| {
                entry
                    .expect("an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        left.sort();
        let mut expected: Vec<String> = (3..13u64)
            .map(|n| format!("launch-20260101-0000{n:02}.log"))
            .chain(others.iter().map(|name| name.to_string()))
            .collect();
        expected.sort();
        assert_eq!(
            left, expected,
            "the 3 oldest launch logs went, nothing else"
        );
    }

    /// The tail returns whole lines (`\r\n` too), holds back a last line
    /// until its newline comes, and gives it up once the writer is gone.
    #[test]
    fn the_log_tail_returns_whole_lines_and_waits_for_the_rest() {
        use std::io::Write;
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir.path().join("x.log");
        let mut tail = LogTail::new(path.clone());
        assert!(tail.read_new(false).is_empty(), "no file yet");
        let mut file = File::create(&path).expect("a log");
        file.write_all(b"one\r\ntwo\nthr").expect("written");
        assert_eq!(tail.read_new(false), ["one", "two"]);
        file.write_all(b"ee\nfour").expect("written");
        assert_eq!(tail.read_new(false), ["three"]);
        assert!(tail.read_new(false).is_empty(), "four has no newline yet");
        assert_eq!(tail.read_new(true), ["four"], "the writer is gone");
        assert!(tail.read_new(true).is_empty());
        file.write_all(&[0xff, b'\n']).expect("written");
        assert_eq!(
            tail.read_new(false),
            ["\u{fffd}"],
            "bad bytes do not stop it"
        );
    }

    /// The last lines of a log: the count asked for, and a read that starts
    /// mid-line drops the broken first line.
    #[test]
    fn the_log_tail_reads_the_last_lines_of_a_file() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir.path().join("x.log");
        let text: String = (1..=300).map(|n| format!("line {n}\n")).collect();
        std::fs::write(&path, text).expect("a log");
        let lines = read_log_tail(&path, 200);
        assert_eq!(lines.len(), 200);
        assert_eq!(lines.first().map(String::as_str), Some("line 101"));
        assert_eq!(lines.last().map(String::as_str), Some("line 300"));
        assert_eq!(read_log_tail(&path, 2), ["line 299", "line 300"]);
        assert!(read_log_tail(&dir.path().join("none.log"), 5).is_empty());
        // Larger than the read window: only whole lines come back.
        let big: String = (0..40_000).map(|_| "x".repeat(19) + "\n").collect();
        std::fs::write(&path, big).expect("a big log");
        let lines = read_log_tail(&path, 100_000);
        assert!(
            lines.len() < 40_000 && lines.len() > 1000,
            "{}",
            lines.len()
        );
        assert!(lines.iter().all(|line| line == &"x".repeat(19)));
    }

    /// The Runner follows the log file: a real child's stdout and stderr
    /// both arrive through `take_new_lines`, after the launch header, and
    /// both are in the log file.
    #[test]
    fn the_runner_tails_a_real_childs_stdout_and_stderr() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let logs = dir.path().join("logs");
        let spec = cmd_spec(
            dir.path(),
            &["/C", "echo", "hello", "&", "echo", "oops", "1>&2"],
        );
        let mut runner = Runner::new();
        runner.start_in(&spec, &logs).expect("starts");
        let mut lines = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let running = runner.is_running();
            lines.extend(runner.take_new_lines());
            if !running || Instant::now() > deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(runner.exited().map(|(code, _)| code), Some(0), "{lines:?}");
        assert!(
            lines
                .iter()
                .any(|line| line.contains("launching cmd /C echo hello"))
        );
        assert!(lines.iter().any(|line| line.contains("cwd ")));
        let log_line = lines
            .iter()
            .position(|line| line.contains("log ") && line.contains("launch-"))
            .expect("a log line");
        // The child's own lines (the header line names them too).
        let hello = lines
            .iter()
            .position(|line| line.trim_end().ends_with("s] hello"))
            .expect("stdout");
        let oops = lines
            .iter()
            .position(|line| line.trim_end().ends_with("s] oops"))
            .expect("stderr");
        assert!(log_line < hello && hello < oops, "{lines:?}");
        let logged: Vec<_> = std::fs::read_dir(&logs)
            .expect("the logs folder")
            .map(|entry| entry.expect("an entry").path())
            .collect();
        assert_eq!(logged.len(), 1, "{logged:?}");
        let text = std::fs::read_to_string(&logged[0]).expect("the log");
        assert!(text.contains("hello") && text.contains("oops"), "{text:?}");
    }

    /// The launcher's own header lines come first in the launch log, ahead
    /// of whatever the child writes.
    #[test]
    fn the_log_starts_with_the_headers_the_spec_names() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let logs = dir.path().join("logs");
        let mut spec = cmd_spec(dir.path(), &["/C", "echo", "from-the-child"]);
        spec.log_header = vec!["flags you set: LARP_X=1, LARP_Y off".to_string()];
        let mut launched = spawn_logged(&spec, &logs).expect("starts");
        let deadline = Instant::now() + Duration::from_secs(20);
        while launched.outcome(SURVIVAL_WINDOW) == LaunchOutcome::Pending
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        let text = std::fs::read_to_string(launched.log()).expect("the log");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines.first().copied(),
            Some("emu launcher: flags you set: LARP_X=1, LARP_Y off"),
            "{text:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("from-the-child")),
            "{text:?}"
        );
    }

    /// A launch that ends at once is reported with its exit code and the
    /// log's path — what the close-on-launch windows show instead of
    /// closing.
    #[test]
    fn an_early_exit_is_reported_with_its_code_and_log() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let logs = dir.path().join("logs");
        let mut launched =
            spawn_logged(&cmd_spec(dir.path(), &["/C", "exit", "3"]), &logs).expect("starts");
        let deadline = Instant::now() + Duration::from_secs(20);
        let outcome = loop {
            let outcome = launched.outcome(SURVIVAL_WINDOW);
            if outcome != LaunchOutcome::Pending || Instant::now() > deadline {
                break outcome;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let LaunchOutcome::Exited {
            code,
            secs,
            message,
        } = outcome
        else {
            panic!("expected an exit, got {outcome:?}");
        };
        assert_eq!(code, 3);
        assert!(secs < SURVIVAL_WINDOW.as_secs());
        assert_eq!(
            message,
            format!(
                "cmd exited with code 3 after {secs}s. Log: {}",
                launched.log().display()
            )
        );
        assert!(launched.log().is_file());
    }

    /// A launch still running when the window is over has survived — and
    /// one that is not yet past it is pending.
    #[test]
    fn a_running_launch_survives_the_window() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let logs = dir.path().join("logs");
        let spec = cmd_spec(
            dir.path(),
            &["/C", "ping", "-n", "6", "127.0.0.1", ">", "nul"],
        );
        let mut launched = spawn_logged(&spec, &logs).expect("starts");
        let window = Duration::from_millis(600);
        assert_eq!(launched.outcome(window), LaunchOutcome::Pending);
        std::thread::sleep(Duration::from_millis(750));
        assert_eq!(launched.outcome(window), LaunchOutcome::Survived);
        launched.kill();
    }

    /// Letting go of a launch (what a closing window does) does not end
    /// the child: it goes on and finishes its work.
    #[test]
    fn letting_go_of_a_launch_does_not_end_the_child() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let logs = dir.path().join("logs");
        let spec = cmd_spec(
            dir.path(),
            &[
                "/C",
                "ping",
                "-n",
                "3",
                "127.0.0.1",
                ">",
                "nul",
                "&",
                "echo",
                "done",
                ">",
                "marker.txt",
            ],
        );
        let launched = spawn_logged(&spec, &logs).expect("starts");
        drop(launched);
        let marker = dir.path().join("marker.txt");
        let deadline = Instant::now() + Duration::from_secs(20);
        while !marker.is_file() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(marker.is_file(), "the child outlived its handle");
    }

    /// A program that cannot be started leaves no empty log behind.
    #[test]
    fn a_failed_start_leaves_no_log() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let logs = dir.path().join("logs");
        let spec = LaunchSpec {
            program: dir.path().join("no-such-program.exe"),
            args: Vec::new(),
            cwd: dir.path().to_path_buf(),
            env: Vec::new(),
            env_remove: Vec::new(),
            log_header: Vec::new(),
        };
        assert!(spawn_logged(&spec, &logs).is_err());
        let left = std::fs::read_dir(&logs)
            .map(|entries| entries.count())
            .unwrap_or(0);
        assert_eq!(left, 0, "no launch log left behind");
    }
}
