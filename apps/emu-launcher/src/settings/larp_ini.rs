//! larp's own settings file (`settings.ini`): a parsed model with a writer
//! that changes nothing but the one `key = value` line it is asked to, the
//! lookup of where the file lives, and a session that keeps the model in
//! step with the file on disk.
//!
//! The file is a header comment block, then sections (`[picture]`,
//! `[untested]`), each a run of options. An option is a comment block
//! directly above its line:
//!
//! ```text
//! ; <Label>. <Description>
//! ; Values: default, a, b. Takes effect <when>. <ENV> wins over it.
//! key = value
//! ```
//!
//! (the `Takes effect` text and the `<ENV> wins over it.` sentence are
//! optional). A `Values` entry may also be a range of whole numbers, `0 to 30`.
//! larp's F10 menu writes the same file keeping these comments, so this
//! module does too: every line it does not rewrite stays byte for byte, line
//! endings included.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use super::{LarpFpsCap, LarpFrameGen, LarpOptions, LarpReflex, LarpTextures, LarpUpscaler};
use super::{LarpUpscalerQuality, Settings};
use crate::vodka_release::{PROGRAMS, programs};

/// The value that leaves an option to the title's (or larp's) own.
pub const DEFAULT_VALUE: &str = "default";

/// The copy of the file the launcher makes before its first write in a
/// session, beside the file.
pub const BACKUP_NAME: &str = "settings.ini.bak-launcher";

/// The file a write goes to first, beside the real one.
const TEMP_NAME: &str = "settings.ini.tmp-launcher";

/// Why a write was refused or failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IniError {
    /// The file has no such option.
    UnknownKey(String),
    /// The option does not list this value.
    BadValue { key: String, value: String },
    /// There is no settings file (yet).
    NoFile,
    /// Reading, backing up or writing the file failed.
    Io(String),
}

impl std::fmt::Display for IniError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IniError::UnknownKey(key) => write!(f, "settings.ini has no option {key}"),
            IniError::BadValue { key, value } => {
                write!(f, "{value} is not one of the values of {key}")
            }
            IniError::NoFile => write!(f, "larp has not made its settings file yet"),
            IniError::Io(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for IniError {}

/// One section of the file: its name and the comment block above its header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IniSection {
    pub name: String,
    /// The comment lines directly above `[name]`, without their `; `, joined
    /// by a space.
    pub note: String,
}

/// One option: what its comment block says and what it is set to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IniOption {
    pub key: String,
    /// The text before the first `. ` of the block's first line.
    pub label: String,
    /// The rest of that line.
    pub description: String,
    /// The values the option accepts, `default` first (a range such as
    /// `0 to 30` is expanded).
    pub values: Vec<String>,
    /// The `Takes effect …` text (without its closing full stop); empty when
    /// the block has none.
    pub takes_effect: String,
    /// The environment variable that wins over the option, when named.
    pub env: Option<String>,
    /// The value in the file now.
    pub value: String,
    /// Index into [`LarpIni::sections`].
    pub section: usize,
    /// Index of the `key = value` line.
    line: usize,
}

/// The parsed file. It keeps every line with its own terminator, so the text
/// it writes differs from the text it read only in the lines [`set`] changed.
///
/// [`set`]: LarpIni::set
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LarpIni {
    lines: Vec<String>,
    sections: Vec<IniSection>,
    options: Vec<IniOption>,
}

/// A line without its terminator, and the terminator.
fn split_eol(line: &str) -> (&str, &str) {
    if let Some(body) = line.strip_suffix("\r\n") {
        (body, "\r\n")
    } else if let Some(body) = line.strip_suffix('\n') {
        (body, "\n")
    } else {
        (line, "")
    }
}

/// The comment lines of a block as one text: each without its `;` and the
/// space after it, joined by a space.
fn comment_text(block: &[&str]) -> String {
    block
        .iter()
        .map(|line| line.trim_start_matches(';').trim())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The values of a `Values` list: `default` is always first and a
/// `lo to hi` entry is expanded to its whole numbers.
fn expand_values(list: &str) -> Vec<String> {
    let mut values = vec![DEFAULT_VALUE.to_string()];
    for entry in list.split(", ") {
        let entry = entry.trim();
        if entry.is_empty() || entry == DEFAULT_VALUE {
            continue;
        }
        let range = entry.split_once(" to ").and_then(|(lo, hi)| {
            Some((
                lo.trim().parse::<i64>().ok()?,
                hi.trim().parse::<i64>().ok()?,
            ))
        });
        match range {
            Some((lo, hi)) if lo <= hi && hi - lo <= 1000 => {
                values.extend((lo..=hi).map(|number| number.to_string()));
            }
            _ => values.push(entry.to_string()),
        }
    }
    values
}

/// What a `; Values: …` line says: the values, the `Takes effect` text and
/// the environment variable that wins.
fn parse_values_line(body: &str) -> (Vec<String>, String, Option<String>) {
    // The env sentence closes the line: `LARP_X wins over it.`
    let mut rest = body.trim();
    let mut env = None;
    if let Some(head) = rest.strip_suffix(" wins over it.")
        && let Some((before, name)) = head.rsplit_once(' ')
        && (name.starts_with("LARP_") || name.starts_with("DARNER_"))
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
    {
        env = Some(name.to_string());
        rest = before.trim_end();
    }
    match rest.split_once(". Takes effect") {
        Some((list, effect)) => (
            expand_values(list),
            format!("Takes effect{}", effect.trim_end().trim_end_matches('.')),
            env,
        ),
        None => (
            expand_values(rest.trim_end_matches('.')),
            String::new(),
            env,
        ),
    }
}

impl LarpIni {
    /// Parses the file's text. It never fails: lines that are neither
    /// comments, headers nor `key = value` are kept and ignored.
    pub fn parse(text: &str) -> LarpIni {
        let lines: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
        let mut sections: Vec<IniSection> = Vec::new();
        let mut options: Vec<IniOption> = Vec::new();
        // The comment lines since the last blank or other line.
        let mut block: Vec<&str> = Vec::new();
        for (index, raw) in lines.iter().enumerate() {
            let (content, _) = split_eol(raw);
            let trimmed = content.trim();
            if trimmed.starts_with(';') {
                block.push(trimmed);
                continue;
            }
            if let Some(name) = trimmed
                .strip_prefix('[')
                .and_then(|rest| rest.strip_suffix(']'))
            {
                sections.push(IniSection {
                    name: name.trim().to_string(),
                    note: comment_text(&block),
                });
            } else if let Some((key, value)) = content.split_once('=') {
                let key = key.trim();
                let is_key =
                    !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                if is_key && !sections.is_empty() {
                    let (label, description, values, takes_effect, env) = describe(&block);
                    options.push(IniOption {
                        key: key.to_string(),
                        label,
                        description,
                        values,
                        takes_effect,
                        env,
                        value: value.trim().to_string(),
                        section: sections.len() - 1,
                        line: index,
                    });
                }
            }
            block.clear();
        }
        LarpIni {
            lines,
            sections,
            options,
        }
    }

    /// The file's text: every line as read, less what [`set`](Self::set)
    /// changed.
    pub fn to_text(&self) -> String {
        self.lines.concat()
    }

    pub fn sections(&self) -> &[IniSection] {
        &self.sections
    }

    pub fn options(&self) -> &[IniOption] {
        &self.options
    }

    pub fn option(&self, key: &str) -> Option<&IniOption> {
        self.options.iter().find(|option| option.key == key)
    }

    /// The value of an option in the file now.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.option(key).map(|option| option.value.as_str())
    }

    /// Sets an option to one of the values it lists (matched ignoring case;
    /// written as the list spells it). Only that line changes. Returns
    /// whether the file's text changed.
    pub fn set(&mut self, key: &str, value: &str) -> Result<bool, IniError> {
        let index = self
            .options
            .iter()
            .position(|option| option.key == key)
            .ok_or_else(|| IniError::UnknownKey(key.to_string()))?;
        let canonical = self.options[index]
            .values
            .iter()
            .find(|allowed| allowed.eq_ignore_ascii_case(value.trim()))
            .cloned()
            .ok_or_else(|| IniError::BadValue {
                key: key.to_string(),
                value: value.to_string(),
            })?;
        if self.options[index].value == canonical {
            return Ok(false);
        }
        let line = self.options[index].line;
        let raw = &self.lines[line];
        let (content, eol) = split_eol(raw);
        // Keep what is before the value (the key and its `=` with their
        // spacing) and what is after it.
        let equals = content.find('=').unwrap_or(0);
        let after_equals = &content[equals + 1..];
        let leading = after_equals.len() - after_equals.trim_start().len();
        let start = equals + 1 + leading;
        let end = start + after_equals.trim().len();
        self.lines[line] = format!(
            "{}{}{}{}",
            &content[..start],
            canonical,
            &content[end..],
            eol
        );
        self.options[index].value = canonical;
        Ok(true)
    }

    /// How many options are not at `default`.
    pub fn changed_count(&self) -> usize {
        self.options
            .iter()
            .filter(|option| option.value != DEFAULT_VALUE)
            .count()
    }

    /// Sets every option to `default`. Returns how many changed.
    pub fn reset_all(&mut self) -> usize {
        let keys: Vec<String> = self
            .options
            .iter()
            .filter(|option| option.value != DEFAULT_VALUE)
            .map(|option| option.key.clone())
            .collect();
        keys.iter()
            .filter(|key| matches!(self.set(key, DEFAULT_VALUE), Ok(true)))
            .count()
    }
}

/// Label, description, values, `Takes effect` text and env of the option
/// whose comment block is `block`.
fn describe(block: &[&str]) -> (String, String, Vec<String>, String, Option<String>) {
    let values_at = block.iter().position(|line| {
        line.trim_start_matches(';')
            .trim_start()
            .starts_with("Values:")
    });
    let head = &block[..values_at.unwrap_or(block.len())];
    let text = comment_text(head);
    let (label, description) = match text.split_once(". ") {
        Some((label, description)) => (label.to_string(), description.to_string()),
        None => (text.trim_end_matches('.').to_string(), String::new()),
    };
    let (values, takes_effect, env) = match values_at {
        Some(at) => {
            let line = block[at].trim_start_matches(';').trim_start();
            parse_values_line(line.trim_start_matches("Values:").trim_start())
        }
        None => (vec![DEFAULT_VALUE.to_string()], String::new(), None),
    };
    (label, description, values, takes_effect, env)
}

// ---------------------------------------------------------------------------
// Where the file lives.

/// larp's data folder: `LARP_DATA_DIR` when set and not empty, else
/// `%LOCALAPPDATA%\larp\data`.
pub fn larp_data_dir() -> Option<PathBuf> {
    // The unit tests must never reach the machine's real settings file.
    if cfg!(test) {
        return None;
    }
    larp_data_dir_from(
        std::env::var_os("LARP_DATA_DIR").as_deref(),
        std::env::var_os("LOCALAPPDATA").as_deref(),
    )
}

/// [`larp_data_dir`] with the two variables given.
pub fn larp_data_dir_from(
    data_dir: Option<&std::ffi::OsStr>,
    local_app_data: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    match data_dir.filter(|value| !value.is_empty()) {
        Some(dir) => Some(PathBuf::from(dir)),
        None => local_app_data
            .filter(|value| !value.is_empty())
            .map(|base| PathBuf::from(base).join("larp").join("data")),
    }
}

/// larp's data folder for a launch: the one shared save folder,
/// `%LOCALAPPDATA%\larp\data` (`shared`), unless `data_dir` (the launcher's
/// own `LARP_DATA_DIR`) is set and not empty.
pub fn larp_data_dir_for(
    data_dir: Option<&std::ffi::OsStr>,
    shared: Option<&Path>,
) -> Option<PathBuf> {
    match data_dir.filter(|value| !value.is_empty()) {
        Some(dir) => Some(PathBuf::from(dir)),
        None => shared.map(Path::to_path_buf),
    }
}

/// The data folder a launch with these settings passes as `LARP_DATA_DIR`
/// (what the Game settings page and the textures lookup read): a value of the
/// Flags tab, else the launcher's own `LARP_DATA_DIR`, else the shared save
/// folder. A flag that is off means larp's own default, which is that same
/// folder. (The unit tests see no environment.)
pub fn larp_data_dir_for_settings(settings: &Settings) -> Option<PathBuf> {
    let shared = crate::settings::shared_saves_dir();
    if settings.larp_flags_off.contains("LARP_DATA_DIR") {
        return shared;
    }
    if let Some(value) = settings
        .larp_flags
        .get("LARP_DATA_DIR")
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
    {
        return Some(PathBuf::from(value));
    }
    let data_dir = if cfg!(test) {
        None
    } else {
        std::env::var_os("LARP_DATA_DIR")
    };
    larp_data_dir_for(data_dir.as_deref(), shared.as_deref())
}

/// The title id in a `MicrosoftGame.Config`: the text of `<TitleId>`, read as
/// hexadecimal and written as eight hex digits (as larp names the folder).
pub fn title_id_from_config(text: &str) -> Option<String> {
    let start = text.find("<TitleId>")? + "<TitleId>".len();
    let end = start + text[start..].find("</TitleId>")?;
    let id = u32::from_str_radix(text[start..end].trim(), 16).ok()?;
    Some(format!("{id:08X}"))
}

/// The `MicrosoftGame.config` beside the game exe (or in its parent folder,
/// e.g. when the exe sits inside `Files\`), matching any case.
pub fn game_config_beside(game_exe: &Path) -> Option<PathBuf> {
    let find_in = |dir: &Path| {
        std::fs::read_dir(dir)
            .ok()?
            .filter_map(Result::ok)
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .eq_ignore_ascii_case("MicrosoftGame.config")
            })
            .map(|entry| entry.path())
    };
    let dir = game_exe.parent()?;
    find_in(dir).or_else(|| dir.parent().and_then(find_in))
}

/// Where larp keeps this title's settings file: `<data dir>\<TITLEID>\settings.ini`
/// with the id read from the `MicrosoftGame.Config` beside `game_exe`. When
/// the config cannot be read (or has no id), the only `*\settings.ini` under
/// the data dir, if there is exactly one. `None` when the file does not exist
/// (larp makes it on the first launch).
pub fn larp_settings_path(game_exe: &Path) -> Option<PathBuf> {
    larp_settings_path_in(game_exe, &larp_data_dir()?)
}

/// [`larp_settings_path`] under a given data dir.
pub fn larp_settings_path_in(game_exe: &Path, data_dir: &Path) -> Option<PathBuf> {
    let id = game_config_beside(game_exe)
        .and_then(|config| std::fs::read_to_string(config).ok())
        .and_then(|text| title_id_from_config(&text));
    if let Some(id) = id {
        let path = data_dir.join(id).join("settings.ini");
        return path.is_file().then_some(path);
    }
    let mut found = std::fs::read_dir(data_dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("settings.ini"))
        .filter(|path| path.is_file());
    let only = found.next()?;
    found.next().is_none().then_some(only)
}

/// Writes `text` to `path` through a temp file in the same folder and a
/// rename, so a reader never sees half a file and a failed write leaves the
/// old file as it was.
pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let temp = dir.join(TEMP_NAME);
    let result = (|| {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if result.is_err() && temp.is_file() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

// ---------------------------------------------------------------------------
// The launcher options that live in this file.

/// The six launcher options that are larp options too, as (settings.ini key,
/// value) of `larp`: only the ones that are not at their default.
pub fn launcher_values_to_migrate(larp: &LarpOptions) -> Vec<(&'static str, String)> {
    let mut values = Vec::new();
    let mut add = |key: &'static str, value: &str| {
        if value != DEFAULT_VALUE {
            values.push((key, value.to_string()));
        }
    };
    add("frame_rate", larp.fps_cap.ini_value());
    add("upscaler", larp.upscaler.ini_value());
    add("upscaler_mode", larp.upscaler_quality.ini_value());
    add("frame_generation", larp.frame_generation.ini_value());
    add("reflex", larp.reflex.ini_value());
    add("texture_detail", larp.textures.ini_value());
    values
}

/// Puts the six launcher fields back to their defaults (after their values
/// went into the file).
pub fn reset_migrated_fields(larp: &mut LarpOptions) {
    larp.fps_cap = LarpFpsCap::default();
    larp.upscaler = LarpUpscaler::default();
    larp.upscaler_quality = LarpUpscalerQuality::default();
    larp.frame_generation = LarpFrameGen::default();
    larp.reflex = LarpReflex::default();
    larp.textures = LarpTextures::default();
}

/// Whether larp is busy with its settings file: the launcher's own child is
/// running, or a `larp.exe` whose image is the configured one is.
pub fn larp_busy(child_running: bool, larp_exe: Option<&Path>, running_images: &[PathBuf]) -> bool {
    child_running || larp_exe.is_some_and(|exe| image_is_running(exe, running_images))
}

/// Whether one of the running `images` is `exe`: the same path in any case,
/// slashes and a `\\?\` prefix aside.
pub fn image_is_running(exe: &Path, running_images: &[PathBuf]) -> bool {
    fn normal(path: &Path) -> String {
        path.to_string_lossy()
            .replace('/', "\\")
            .trim_start_matches(r"\\?\")
            .to_lowercase()
    }
    let exe = normal(exe);
    running_images.iter().any(|image| normal(image) == exe)
}

/// Match either edition, including Continued's optional native renderer.
pub fn vodka_running_in(home: &Path, running_images: &[PathBuf]) -> bool {
    PROGRAMS
        .iter()
        .any(|name| image_is_running(&home.join(name), running_images))
}

pub fn vodka_busy(settings: &Settings, vodka_images: &dyn Fn() -> Vec<PathBuf>) -> bool {
    let home = settings.vodka_home_dir();
    programs(&home).0.is_file() && vodka_running_in(&home, &vodka_images())
}

/// The image paths of the running `larp.exe` processes.
pub fn running_larp_images() -> Vec<PathBuf> {
    running_images_named(&["larp.exe"])
}

fn vodka_process_names() -> impl Iterator<Item = &'static str> {
    PROGRAMS.iter().filter_map(|name| name.rsplit('/').next())
}

pub fn running_vodka_images() -> Vec<PathBuf> {
    running_images_named(&vodka_process_names().collect::<Vec<_>>())
}

pub fn running_port_images() -> Vec<PathBuf> {
    let names = ["larp.exe", "darner.exe", "MiniXS.exe"]
        .into_iter()
        .chain(vodka_process_names())
        .collect::<Vec<_>>();
    running_images_named(&names)
}

/// Whether any port or emulator executable is running.
pub fn any_runner_running(all_running: &[PathBuf]) -> bool {
    !all_running.is_empty()
}

/// Whether any running image in `all_running` is not one of `own_exes` inside
/// `own_home` (directly or under `bin\`).
pub fn any_other_runner_running(own_home: &Path, own_exes: &[&str], all_running: &[PathBuf]) -> bool {
    let own_paths: Vec<PathBuf> = own_exes
        .iter()
        .flat_map(|exe| [own_home.join(exe), own_home.join("bin").join(exe)])
        .collect();
    all_running.iter().any(|image| {
        let single = std::slice::from_ref(image);
        !own_paths
            .iter()
            .any(|candidate| image_is_running(candidate, single))
    })
}

/// The image paths of the running processes whose exe is called one of
/// `names` (any case).
pub fn running_images_named(names: &[&str]) -> Vec<PathBuf> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::core::PWSTR;

    let mut images = Vec::new();
    // SAFETY: a process snapshot walked with the documented first/next calls
    // on an entry whose size is set; each opened handle is closed.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return images;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let length = entry
                .szExeFile
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..length]);
            if names.iter().any(|wanted| name.eq_ignore_ascii_case(wanted))
                && let Ok(process) = OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION,
                    false,
                    entry.th32ProcessID,
                )
            {
                let mut buffer = vec![0u16; 1024];
                let mut size = buffer.len() as u32;
                if QueryFullProcessImageNameW(
                    process,
                    PROCESS_NAME_WIN32,
                    PWSTR(buffer.as_mut_ptr()),
                    &mut size,
                )
                .is_ok()
                {
                    images.push(PathBuf::from(String::from_utf16_lossy(
                        &buffer[..size as usize],
                    )));
                }
                let _ = CloseHandle(process);
            }
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    images
}

// ---------------------------------------------------------------------------
// The session: the model kept in step with the file.

/// How often the file and the process list are looked at.
pub const POLL_EVERY: Duration = Duration::from_secs(1);

/// What a window keeps of larp's settings file: where it is, the parsed
/// model, whether larp is running (the launcher must not write then) and the
/// one backup per session.
#[derive(Debug, Default)]
pub struct IniSession {
    /// Where larp's data folder is: set by the caller ([`Self::with_data_dir`])
    /// or, otherwise, followed from the settings at each tick (a package
    /// install has it in its own folder).
    data_dir: Option<PathBuf>,
    /// `data_dir` was given and is not followed.
    fixed_dir: bool,
    path: Option<PathBuf>,
    ini: Option<LarpIni>,
    stamp: Option<(SystemTime, u64)>,
    backed_up: bool,
    busy: bool,
    /// What keeps the file busy is VODKA (and no larp): the refusal names it.
    vodka_running: bool,
    checked: Option<Instant>,
    /// The last failure to write, for the window to show.
    pub error: Option<String>,
}

impl IniSession {
    pub fn new() -> IniSession {
        IniSession::default()
    }

    /// A session that looks for the file under `data_dir` instead of larp's
    /// own data folder.
    pub fn with_data_dir(data_dir: PathBuf) -> IniSession {
        IniSession {
            data_dir: Some(data_dir),
            fixed_dir: true,
            ..IniSession::default()
        }
    }

    /// The parsed file, once it exists.
    pub fn ini(&self) -> Option<&LarpIni> {
        self.ini.as_ref()
    }

    /// Whether larp is running, as of the last [`tick`](Self::tick).
    pub fn busy(&self) -> bool {
        self.busy
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn stamp_of(path: &Path) -> Option<(SystemTime, u64)> {
        let meta = std::fs::metadata(path).ok()?;
        Some((meta.modified().ok()?, meta.len()))
    }

    /// Reads the file again when its modification time or size changed (or
    /// finds it when it appeared); forgets it when it is gone. Returns
    /// whether the model changed.
    fn refresh(&mut self, game_exe: Option<&Path>) -> bool {
        if self.path.is_none() {
            self.path = game_exe.and_then(|exe| {
                self.data_dir
                    .as_ref()
                    .and_then(|dir| larp_settings_path_in(exe, dir))
            });
        }
        let Some(path) = self.path.clone() else {
            return std::mem::take(&mut self.ini).is_some();
        };
        let stamp = Self::stamp_of(&path);
        if stamp.is_none() {
            self.path = None;
            self.stamp = None;
            return std::mem::take(&mut self.ini).is_some();
        }
        if stamp == self.stamp && self.ini.is_some() {
            return false;
        }
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                self.ini = Some(LarpIni::parse(&text));
                self.stamp = stamp;
                true
            }
            Err(_) => false,
        }
    }

    /// Polls a community port's `settings.ini` inside `data_dir` at most every
    /// [`POLL_EVERY`] (or immediately when `data_dir` changes), without
    /// migrating `settings.larp` fields or inspecting `larp.exe`.
    pub fn tick_port(
        &mut self,
        now: Instant,
        game_exe: Option<&Path>,
        data_dir: &Path,
        port_running: bool,
    ) {
        let dir_changed = self.data_dir.as_deref() != Some(data_dir);
        if !dir_changed
            && self
                .checked
                .is_some_and(|last| now.duration_since(last) < POLL_EVERY)
        {
            self.busy = port_running;
            return;
        }
        self.checked = Some(now);
        if dir_changed {
            self.data_dir = Some(data_dir.to_path_buf());
            self.path = None;
            self.ini = None;
            self.stamp = None;
            self.backed_up = false;
            self.error = None;
        }
        self.busy = port_running;
        self.vodka_running = false;
        self.refresh(game_exe);
    }

    /// Once a second: finds or re-reads the file, looks whether larp runs
    /// (`child_running`: the launcher's own child; `images`: the running
    /// `larp.exe` images, asked only when due), and moves the launcher's own
    /// values of the six options into the file once it exists and larp is not
    /// running. A `vodka.exe` of the VODKA home counts as running too (it
    /// reads and writes the same file): that is looked at only when VODKA is
    /// installed. Returns whether `settings` changed (to be saved).
    pub fn tick(
        &mut self,
        now: Instant,
        settings: &mut Settings,
        child_running: bool,
        images: &dyn Fn() -> Vec<PathBuf>,
    ) -> bool {
        self.tick_with(now, settings, child_running, images, &running_vodka_images)
    }

    /// [`Self::tick`] with the lookup of the running VODKA images given too.
    pub(crate) fn tick_with(
        &mut self,
        now: Instant,
        settings: &mut Settings,
        child_running: bool,
        images: &dyn Fn() -> Vec<PathBuf>,
        vodka_images: &dyn Fn() -> Vec<PathBuf>,
    ) -> bool {
        if self
            .checked
            .is_some_and(|last| now.duration_since(last) < POLL_EVERY)
        {
            return false;
        }
        self.checked = Some(now);
        if !self.fixed_dir {
            // larp's data folder follows the larp.exe in use: a new install
            // or a changed larp.exe means another settings file.
            let wanted = larp_data_dir_for_settings(settings);
            if wanted != self.data_dir {
                self.data_dir = wanted;
                self.path = None;
                self.ini = None;
                self.stamp = None;
                self.backed_up = false;
            }
        }
        let game_exe = settings.resolved_game_exe();
        self.refresh(game_exe.as_deref());
        let larp_exe = settings.resolved_larp_exe();
        let larp_busy = larp_busy(child_running, larp_exe.as_deref(), &images());
        let vodka_busy = vodka_busy(settings, vodka_images);
        self.busy = larp_busy || vodka_busy;
        self.vodka_running = vodka_busy && !larp_busy;
        if self.ini.is_some() && !self.busy {
            return self.migrate(&mut settings.larp);
        }
        false
    }

    /// Writes the launcher's non-default values of the six options into the
    /// file, then resets those fields. Nothing is reset when the write
    /// failed (it is tried again). Returns whether `larp` changed.
    fn migrate(&mut self, larp: &mut LarpOptions) -> bool {
        let values = launcher_values_to_migrate(larp);
        if values.is_empty() {
            return false;
        }
        match self.set_many(&values) {
            Ok(()) => {
                reset_migrated_fields(larp);
                true
            }
            Err(error) => {
                self.error = Some(error.to_string());
                false
            }
        }
    }

    /// Sets one option in the file.
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), IniError> {
        self.set_many(&[(key, value.to_string())])
    }

    /// Sets options in the file with one write. Refused while larp runs. The
    /// first write of the session copies the file to [`BACKUP_NAME`] first.
    /// Nothing is written when any value is refused.
    pub fn set_many(&mut self, values: &[(&str, String)]) -> Result<(), IniError> {
        self.edit(|ini| {
            let mut changed = 0;
            for (key, value) in values {
                changed += usize::from(ini.set(key, value)?);
            }
            Ok(changed)
        })
        .map(|_| ())
    }

    /// Sets every option of the file to `default`, by the same write path
    /// (so with the backup). Returns how many options changed.
    pub fn reset_all(&mut self) -> Result<usize, IniError> {
        self.edit(|ini| Ok(ini.reset_all()))
    }

    /// The one write path: refused while larp runs; first re-reads the file
    /// when it changed on disk (the F10 menu's changes are kept); applies
    /// `change` to a copy and, when it changed anything (the number it
    /// returns), makes the session's backup and writes the file atomically.
    /// Nothing is written when `change` fails.
    fn edit(
        &mut self,
        change: impl FnOnce(&mut LarpIni) -> Result<usize, IniError>,
    ) -> Result<usize, IniError> {
        if self.busy {
            return Err(IniError::Io(
                if self.vodka_running {
                    "VODKA is running"
                } else {
                    "larp is running"
                }
                .to_string(),
            ));
        }
        let path = self.path.clone().ok_or(IniError::NoFile)?;
        if Self::stamp_of(&path) != self.stamp {
            let text = std::fs::read_to_string(&path).map_err(|e| IniError::Io(e.to_string()))?;
            self.ini = Some(LarpIni::parse(&text));
        }
        let mut next = self.ini.clone().ok_or(IniError::NoFile)?;
        let changed = change(&mut next)?;
        if changed == 0 {
            return Ok(0);
        }
        if !self.backed_up {
            let backup = path.with_file_name(BACKUP_NAME);
            std::fs::copy(&path, &backup).map_err(|e| IniError::Io(format!("backup: {e}")))?;
            self.backed_up = true;
        }
        write_atomic(&path, &next.to_text()).map_err(|e| IniError::Io(e.to_string()))?;
        self.stamp = Self::stamp_of(&path);
        self.ini = Some(next);
        self.error = None;
        Ok(changed)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// One option of the fixture: key, label, description, values, the
    /// `Takes effect` text, the env var, the current value.
    type Spec = (
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        Option<&'static str>,
        &'static str,
    );

    const PICTURE: &[Spec] = &[
        (
            "resolution",
            "Resolution",
            "Output size the title renders at.",
            "default, 3840x2160, 2560x1440, 1920x1080",
            "at the next start",
            Some("LARP_RESOLUTION"),
            "default",
        ),
        (
            "frame_rate",
            "Frame-rate cap",
            "Frames a second the title aims for.",
            "default, 30, 40, 60",
            "at once",
            Some("LARP_FRAME_RATE"),
            "default",
        ),
        (
            "upscaler",
            "Upscaler",
            "What upscales the picture.",
            "default, off, dlss, fsr",
            "at once: the title makes its renderer's resources again",
            Some("LARP_UPSCALER"),
            "default",
        ),
        (
            "upscaler_mode",
            "Upscaler mode",
            "Render size while DLSS or FSR upscales.",
            "default, quality, balanced, performance, ultra performance",
            "at once",
            Some("LARP_UPSCALER_SCALE"),
            "balanced",
        ),
        (
            "frame_generation",
            "Frame generation",
            "Pictures generated between the title's frames.",
            "default, off, 2x, 3x, 4x",
            "at once",
            Some("LARP_FRAME_GENERATION"),
            "default",
        ),
        (
            "reflex",
            "NVIDIA Reflex",
            "The driver starts each frame's game tick late.",
            "default, off, on, boost",
            "at once",
            Some("LARP_REFLEX"),
            "default",
        ),
        (
            "texture_detail",
            "Texture detail",
            "Streamed textures one or two levels coarser.",
            "default, full, 1 level down, 2 levels down",
            "at once",
            Some("LARP_TEXTURE_DETAIL"),
            "default",
        ),
        (
            "gamma",
            "Gamma",
            "The picture's gamma.",
            "default, 0 to 30",
            "at once",
            None,
            "default",
        ),
    ];

    const UNTESTED: &[Spec] = &[
        (
            "desired_fps",
            "Desired frame rate",
            "A frame rate the title keeps beside the cap.",
            "default, 30, 40, 60",
            "at once",
            None,
            "60",
        ),
        (
            "tex_lod_scale_high",
            "Texture distance, high mat.",
            "Texture detail distance scale, high-detail materials.",
            "default, 0.0625, 0.125, 0.25, -1, +0.5",
            "at once",
            None,
            "default",
        ),
        (
            "lens_flares",
            "Lens flare resolution shift",
            "Resolution of lens flares.",
            "default, 0 to 4",
            "at once",
            None,
            "1",
        ),
    ];

    fn block(spec: &Spec, eol: &str) -> String {
        let (key, label, description, values, takes, env, value) = *spec;
        let mut text = format!("; {label}. {description}{eol}; Values: {values}.");
        if !takes.is_empty() {
            text.push_str(&format!(" Takes effect {takes}."));
        }
        if let Some(env) = env {
            text.push_str(&format!(" {env} wins over it."));
        }
        text.push_str(&format!("{eol}{key} = {value}{eol}"));
        text
    }

    /// A settings file shaped like larp's: a header, `[picture]` and
    /// `[untested]`, each option a comment block and a line, with `eol`
    /// line endings throughout.
    pub(crate) fn fixture(eol: &str) -> String {
        let mut text = String::new();
        text.push_str(&format!("; The compatibility layer's settings.{eol};{eol}"));
        text.push_str(&format!(
            "; `default` leaves the title's own value.{eol}{eol}"
        ));
        text.push_str(&format!(
            "; Settings whose effect was read in the title's code.{eol}[picture]{eol}"
        ));
        for spec in PICTURE {
            text.push_str(eol);
            text.push_str(&block(spec, eol));
        }
        text.push_str(&format!(
            "{eol}; Untested: settings the title reads. Quality levels:{eol}; low, medium, high, ultra.{eol}[untested]{eol}"
        ));
        for spec in UNTESTED {
            text.push_str(eol);
            text.push_str(&block(spec, eol));
        }
        text
    }

    fn total() -> usize {
        PICTURE.len() + UNTESTED.len()
    }

    #[test]
    fn the_file_parses_into_sections_and_options() {
        let ini = LarpIni::parse(&fixture("\n"));
        assert_eq!(ini.options().len(), total());
        let names: Vec<_> = ini.sections().iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["picture", "untested"]);
        assert_eq!(
            ini.sections()[0].note,
            "Settings whose effect was read in the title's code."
        );
        assert_eq!(
            ini.sections()[1].note,
            "Untested: settings the title reads. Quality levels: low, medium, high, ultra."
        );
        let picture = ini.options().iter().filter(|o| o.section == 0).count();
        assert_eq!(picture, PICTURE.len());
        // Everything an option's block says.
        let mode = ini.option("upscaler_mode").expect("an option");
        assert_eq!(mode.label, "Upscaler mode");
        assert_eq!(mode.description, "Render size while DLSS or FSR upscales.");
        assert_eq!(
            mode.values,
            [
                "default",
                "quality",
                "balanced",
                "performance",
                "ultra performance"
            ]
        );
        assert_eq!(mode.takes_effect, "Takes effect at once");
        assert_eq!(mode.env.as_deref(), Some("LARP_UPSCALER_SCALE"));
        assert_eq!(mode.value, "balanced");
        assert_eq!(ini.get("upscaler_mode"), Some("balanced"));
        // A takes-effect text with a colon, an option with no env, a label
        // that ends in a full stop.
        let upscaler = ini.option("upscaler").expect("an option");
        assert_eq!(
            upscaler.takes_effect,
            "Takes effect at once: the title makes its renderer's resources again"
        );
        let gamma = ini.option("gamma").expect("an option");
        assert_eq!(gamma.env, None);
        assert_eq!(
            ini.option("tex_lod_scale_high").map(|o| o.label.as_str()),
            Some("Texture distance, high mat.")
        );
        assert_eq!(
            ini.option("tex_lod_scale_high").map(|o| o.values.clone()),
            Some(
                ["default", "0.0625", "0.125", "0.25", "-1", "+0.5"]
                    .map(String::from)
                    .to_vec()
            )
        );
        // The first value is always `default`.
        assert!(ini.options().iter().all(|o| o.values[0] == "default"));
        assert_eq!(ini.get("nope"), None);
    }

    #[test]
    fn ranges_expand_to_whole_numbers() {
        let ini = LarpIni::parse(&fixture("\n"));
        let gamma = ini.option("gamma").expect("an option");
        assert_eq!(gamma.values.len(), 1 + 31);
        assert_eq!(gamma.values[1], "0");
        assert_eq!(gamma.values[31], "30");
        let flares = ini.option("lens_flares").expect("an option");
        assert_eq!(flares.values, ["default", "0", "1", "2", "3", "4"]);
    }

    #[test]
    fn a_round_trip_with_no_change_is_byte_identical() {
        for eol in ["\n", "\r\n"] {
            let text = fixture(eol);
            assert_eq!(LarpIni::parse(&text).to_text(), text);
        }
        // No final line ending, a blank line, spacing and a stray line all
        // survive too.
        let odd = "[a]\n; X. Y.\n; Values: default, on.\nk =   on  \n\nstray text\nlast = default";
        assert_eq!(LarpIni::parse(odd).to_text(), odd);
        assert_eq!(LarpIni::parse("").to_text(), "");
    }

    #[test]
    fn set_rewrites_only_its_line() {
        for eol in ["\n", "\r\n"] {
            let text = fixture(eol);
            let mut ini = LarpIni::parse(&text);
            assert_eq!(ini.set("frame_rate", "60"), Ok(true));
            assert_eq!(ini.get("frame_rate"), Some("60"));
            let new = ini.to_text();
            let old_lines: Vec<&str> = text.split_inclusive('\n').collect();
            let new_lines: Vec<&str> = new.split_inclusive('\n').collect();
            assert_eq!(old_lines.len(), new_lines.len());
            let different: Vec<usize> = (0..old_lines.len())
                .filter(|&i| old_lines[i] != new_lines[i])
                .collect();
            assert_eq!(different.len(), 1, "one line");
            assert_eq!(
                old_lines[different[0]],
                format!("frame_rate = default{eol}")
            );
            assert_eq!(new_lines[different[0]], format!("frame_rate = 60{eol}"));
            // The same value again changes nothing.
            assert_eq!(ini.set("frame_rate", "60"), Ok(false));
            assert_eq!(ini.to_text(), new);
            // A re-parse sees the new value and nothing else moved.
            let again = LarpIni::parse(&new);
            assert_eq!(again.get("frame_rate"), Some("60"));
            assert_eq!(again.get("upscaler_mode"), Some("balanced"));
            assert_eq!(again.options().len(), total());
        }
    }

    #[test]
    fn set_keeps_the_spacing_around_the_value() {
        let text = "[a]\n; X. Y.\n; Values: default, on, off.\nk   =   on  \n";
        let mut ini = LarpIni::parse(text);
        assert_eq!(ini.set("k", "off"), Ok(true));
        assert_eq!(
            ini.to_text(),
            "[a]\n; X. Y.\n; Values: default, on, off.\nk   =   off  \n"
        );
        // A value matched ignoring case is written as the list spells it.
        assert_eq!(ini.set("k", "ON"), Ok(true));
        assert_eq!(ini.get("k"), Some("on"));
    }

    #[test]
    fn set_rejects_what_the_option_does_not_list() {
        let text = fixture("\n");
        let mut ini = LarpIni::parse(&text);
        assert_eq!(
            ini.set("frame_rate", "50"),
            Err(IniError::BadValue {
                key: "frame_rate".into(),
                value: "50".into()
            })
        );
        assert_eq!(
            ini.set("gamma", "31"),
            Err(IniError::BadValue {
                key: "gamma".into(),
                value: "31".into()
            })
        );
        assert_eq!(ini.set("gamma", "30"), Ok(true));
        assert_eq!(ini.set("gamma", "0"), Ok(true));
        assert_eq!(
            ini.set("nope", "60"),
            Err(IniError::UnknownKey("nope".into()))
        );
        // Refused writes changed nothing but the two good ones.
        assert_eq!(ini.get("frame_rate"), Some("default"));
        // `default` is always allowed.
        assert_eq!(ini.set("upscaler_mode", "default"), Ok(true));
    }

    #[test]
    fn reset_all_sets_every_option_to_default() {
        for eol in ["\n", "\r\n"] {
            let text = fixture(eol);
            let mut ini = LarpIni::parse(&text);
            // The fixture has three options off default (as the user's file).
            assert_eq!(ini.changed_count(), 3);
            assert_eq!(ini.reset_all(), 3);
            assert_eq!(ini.changed_count(), 0);
            assert!(ini.options().iter().all(|o| o.value == "default"));
            let new = ini.to_text();
            assert!(new.contains(&format!("upscaler_mode = default{eol}")));
            assert!(new.contains(&format!("desired_fps = default{eol}")));
            assert!(new.contains(&format!("lens_flares = default{eol}")));
            assert_eq!(LarpIni::parse(&new).options().len(), total());
            // Only those three lines moved.
            let old_lines: Vec<&str> = text.split_inclusive('\n').collect();
            let new_lines: Vec<&str> = new.split_inclusive('\n').collect();
            let moved = (0..old_lines.len())
                .filter(|&i| old_lines[i] != new_lines[i])
                .count();
            assert_eq!(moved, 3);
            assert_eq!(ini.reset_all(), 0, "a second reset has nothing to do");
        }
    }

    fn data_dir_with(text: &str, title_id: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("a temp dir");
        let title = dir.path().join(title_id);
        std::fs::create_dir_all(&title).expect("the title folder");
        let path = title.join("settings.ini");
        std::fs::write(&path, text).expect("the file");
        (dir, path)
    }

    #[test]
    fn writes_are_atomic_and_leave_no_temp_file() {
        let (dir, path) = data_dir_with(&fixture("\n"), "7952987A");
        let mut ini = LarpIni::parse(&std::fs::read_to_string(&path).expect("read"));
        ini.set("reflex", "boost").expect("set");
        write_atomic(&path, &ini.to_text()).expect("written");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), ini.to_text());
        let names: Vec<String> = std::fs::read_dir(path.parent().expect("a folder"))
            .expect("listing")
            .map(|e| {
                e.expect("an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, ["settings.ini"], "no temp file is left");
        drop(dir);
    }

    #[test]
    fn a_failed_write_leaves_the_old_file() {
        let original = fixture("\n");
        let (_dir, path) = data_dir_with(&original, "7952987A");
        // The temp name taken by a folder: the write cannot start.
        std::fs::create_dir(path.with_file_name(TEMP_NAME)).expect("a blocker");
        assert!(write_atomic(&path, "changed").is_err());
        assert_eq!(std::fs::read_to_string(&path).expect("read"), original);
    }

    #[test]
    fn the_title_id_is_read_as_eight_hex_digits() {
        assert_eq!(
            title_id_from_config("<Game><TitleId>7952987A</TitleId></Game>").as_deref(),
            Some("7952987A")
        );
        assert_eq!(
            title_id_from_config("<TitleId> 1a2b </TitleId>").as_deref(),
            Some("00001A2B")
        );
        assert_eq!(title_id_from_config("<TitleId>nothex</TitleId>"), None);
        assert_eq!(title_id_from_config("<Game/>"), None);
    }

    #[test]
    fn the_data_dir_honours_larp_data_dir() {
        use std::ffi::OsStr;
        assert_eq!(
            larp_data_dir_from(
                Some(OsStr::new(r"D:\data")),
                Some(OsStr::new(r"C:\Users\x\AppData\Local"))
            ),
            Some(PathBuf::from(r"D:\data"))
        );
        assert_eq!(
            larp_data_dir_from(None, Some(OsStr::new(r"C:\L"))),
            Some(PathBuf::from(r"C:\L").join("larp").join("data"))
        );
        assert_eq!(
            larp_data_dir_from(Some(OsStr::new("")), Some(OsStr::new(r"C:\L"))),
            Some(PathBuf::from(r"C:\L").join("larp").join("data"))
        );
        assert_eq!(larp_data_dir_from(None, None), None);
    }

    #[test]
    fn the_path_follows_the_title_id_or_the_only_file() {
        let game = tempfile::tempdir().expect("a game folder");
        let exe = game.path().join("game_scarlett_master.exe");
        std::fs::write(&exe, b"MZ").expect("an exe");
        let (data, path) = data_dir_with(&fixture("\n"), "7952987A");
        // With the config (any case of its name): the id's folder.
        std::fs::write(
            game.path().join("MICROSOFTGAME.CONFIG"),
            "<Game><TitleId>7952987A</TitleId></Game>",
        )
        .expect("a config");
        assert_eq!(larp_settings_path_in(&exe, data.path()), Some(path.clone()));
        // An id with no file yet: none (larp makes it on the first launch).
        std::fs::write(
            game.path().join("MICROSOFTGAME.CONFIG"),
            "<Game><TitleId>00000001</TitleId></Game>",
        )
        .expect("a config");
        assert_eq!(larp_settings_path_in(&exe, data.path()), None);
        // No readable config: the only settings file under the data dir.
        std::fs::remove_file(game.path().join("MICROSOFTGAME.CONFIG")).expect("removed");
        assert_eq!(larp_settings_path_in(&exe, data.path()), Some(path));
        // Two candidates: ambiguous, so none.
        let other = data.path().join("0000BEEF");
        std::fs::create_dir_all(&other).expect("a second title");
        std::fs::write(other.join("settings.ini"), "").expect("a second file");
        assert_eq!(larp_settings_path_in(&exe, data.path()), None);
        // No data dir at all.
        assert_eq!(
            larp_settings_path_in(&exe, &data.path().join("missing")),
            None
        );
    }

    #[test]
    fn the_larp_running_guard_is_pure_logic() {
        let exe = PathBuf::from(r"D:\larp\target\release\larp.exe");
        let same_other_case = PathBuf::from(r"d:\LARP\target\release\LARP.EXE");
        let elsewhere = PathBuf::from(r"D:\other\larp.exe");
        assert!(!larp_busy(false, Some(&exe), &[]));
        assert!(larp_busy(true, Some(&exe), &[]), "the launcher's own child");
        assert!(larp_busy(true, None, &[]));
        assert!(
            larp_busy(false, Some(&exe), &[same_other_case]),
            "same image, any case"
        );
        assert!(
            larp_busy(
                false,
                Some(&exe),
                &[PathBuf::from(r"\\?\D:\larp\target\release\larp.exe")]
            ),
            "a verbatim path"
        );
        assert!(
            !larp_busy(false, Some(&exe), &[elsewhere]),
            "another larp.exe"
        );
        assert!(!larp_busy(false, None, &[exe]), "no configured larp.exe");
    }

    /// A settings.toml's `Settings` with a game exe and larp.exe set, and a
    /// settings.ini under a data dir the `MicrosoftGame.Config` points at.
    pub(crate) struct World {
        pub(crate) _root: tempfile::TempDir,
        pub(crate) settings: Settings,
        pub(crate) ini: PathBuf,
        pub(crate) data: PathBuf,
    }

    pub(crate) fn world(ini_text: Option<&str>) -> World {
        let root = tempfile::tempdir().expect("a temp dir");
        let game = root.path().join("game");
        std::fs::create_dir_all(&game).expect("the game folder");
        std::fs::write(game.join("game_scarlett_master.exe"), b"MZ").expect("an exe");
        std::fs::write(
            game.join("MicrosoftGame.Config"),
            "<Game><TitleId>7952987A</TitleId></Game>",
        )
        .expect("a config");
        let larp = root.path().join("larp");
        std::fs::create_dir_all(&larp).expect("the larp folder");
        std::fs::write(larp.join("larp.exe"), b"MZ").expect("a larp");
        let data = root.path().join("data");
        let ini = data.join("7952987A").join("settings.ini");
        if let Some(text) = ini_text {
            std::fs::create_dir_all(ini.parent().expect("a folder")).expect("the title folder");
            std::fs::write(&ini, text).expect("the file");
        }
        let settings = Settings {
            game_dir: Some(game),
            larp_exe: Some(larp.join("larp.exe")),
            ..Default::default()
        };
        World {
            _root: root,
            settings,
            ini,
            data,
        }
    }

    /// A session over the world's data dir only: a test must never reach
    /// the machine's real settings file.
    pub(crate) fn session_for(world: &World) -> IniSession {
        IniSession::with_data_dir(world.data.clone())
    }

    fn user_values() -> LarpOptions {
        LarpOptions {
            fps_cap: LarpFpsCap::Fps60,
            upscaler: LarpUpscaler::Fsr,
            frame_generation: LarpFrameGen::X2,
            ..Default::default()
        }
    }

    #[test]
    fn the_launcher_values_map_to_ini_keys() {
        assert!(launcher_values_to_migrate(&LarpOptions::default()).is_empty());
        assert_eq!(
            launcher_values_to_migrate(&user_values()),
            [
                ("frame_rate", "60".to_string()),
                ("upscaler", "fsr".to_string()),
                ("frame_generation", "2x".to_string()),
            ]
        );
        let all = LarpOptions {
            fps_cap: LarpFpsCap::Fps30,
            upscaler: LarpUpscaler::Dlss,
            upscaler_quality: LarpUpscalerQuality::UltraPerformance,
            frame_generation: LarpFrameGen::X4,
            reflex: LarpReflex::Boost,
            textures: LarpTextures::Optimized,
            ..Default::default()
        };
        assert_eq!(
            launcher_values_to_migrate(&all),
            [
                ("frame_rate", "30".to_string()),
                ("upscaler", "dlss".to_string()),
                ("upscaler_mode", "ultra performance".to_string()),
                ("frame_generation", "4x".to_string()),
                ("reflex", "boost".to_string()),
                ("texture_detail", "1 level down".to_string()),
            ]
        );
        // Every mapped value is one the fixture's lists accept (the real
        // file's lists are the same for these six).
        let mut ini = LarpIni::parse(&fixture("\n"));
        for (key, value) in launcher_values_to_migrate(&all) {
            assert_eq!(ini.set(key, &value), Ok(true), "{key} = {value}");
        }
    }

    #[test]
    fn migration_writes_once_backs_up_and_resets_the_launcher_fields() {
        let text = fixture("\n");
        let mut world = world(Some(&text));
        world.settings.larp = user_values();
        let mut session = session_for(&world);
        let none = || Vec::new();
        let changed = session.tick(Instant::now(), &mut world.settings, false, &none);
        assert!(changed, "settings.toml has to be saved");
        // The fields went back to their defaults.
        assert_eq!(world.settings.larp, LarpOptions::default());
        // Only the three keys changed in the file, nothing else.
        let new = std::fs::read_to_string(&world.ini).expect("read");
        let old_lines: Vec<&str> = text.split_inclusive('\n').collect();
        let new_lines: Vec<&str> = new.split_inclusive('\n').collect();
        assert_eq!(old_lines.len(), new_lines.len());
        let moved: Vec<&str> = (0..old_lines.len())
            .filter(|&i| old_lines[i] != new_lines[i])
            .map(|i| new_lines[i].trim_end())
            .collect();
        assert_eq!(
            moved,
            ["frame_rate = 60", "upscaler = fsr", "frame_generation = 2x"]
        );
        // The backup is the file as it was.
        let backup = world.ini.with_file_name(BACKUP_NAME);
        assert_eq!(std::fs::read_to_string(backup).expect("a backup"), text);
        // The session sees the new values; a second tick migrates nothing.
        assert_eq!(session.ini().and_then(|i| i.get("frame_rate")), Some("60"));
        let later = Instant::now() + Duration::from_secs(5);
        assert!(!session.tick(later, &mut world.settings, false, &none));
        assert_eq!(std::fs::read_to_string(&world.ini).expect("read"), new);
    }

    /// 120 and 240 are the launcher's own caps (passed as `LARP_FRAME_RATE`),
    /// not settings.ini values: the migration moves larp's own four caps into
    /// the file and never these, and the file would refuse them anyway.
    #[test]
    fn the_migration_never_writes_a_120_or_240_cap_into_the_file() {
        // Nothing the launcher can migrate is 120 or 240.
        for cap in LarpFpsCap::ALL {
            let options = LarpOptions {
                fps_cap: cap,
                ..Default::default()
            };
            for (key, value) in launcher_values_to_migrate(&options) {
                assert!(value != "120" && value != "240", "{key} = {value}");
            }
        }
        // A tick with a high cap set migrates the 60 of the launcher's own
        // field and leaves the high cap where it is, out of the file.
        let text = fixture("\n");
        let mut world = world(Some(&text));
        world.settings.larp = user_values();
        world.settings.larp_frame_rate_high = Some(240);
        let mut session = session_for(&world);
        let none = || Vec::new();
        assert!(session.tick(Instant::now(), &mut world.settings, false, &none));
        assert_eq!(world.settings.larp_frame_rate_high, Some(240));
        let new = std::fs::read_to_string(&world.ini).expect("read");
        assert_eq!(LarpIni::parse(&new).get("frame_rate"), Some("60"));
        assert!(
            !new.lines()
                .any(|line| line.trim_start().starts_with("frame_rate")
                    && (line.contains("120") || line.contains("240"))),
            "{new}"
        );
        // The file refuses them when asked.
        let mut ini = LarpIni::parse(&text);
        for value in ["120", "240"] {
            assert!(ini.set("frame_rate", value).is_err(), "{value}");
        }
        assert_eq!(ini.get("frame_rate"), Some("default"));
    }

    #[test]
    fn migration_waits_for_the_file_and_for_larp_to_stop() {
        // No settings.ini yet: the launcher values stay, and no file appears.
        let mut world = world(None);
        world.settings.larp = user_values();
        let mut session = session_for(&world);
        let none = || Vec::new();
        assert!(!session.tick(Instant::now(), &mut world.settings, false, &none));
        assert_eq!(world.settings.larp, user_values());
        assert!(session.ini().is_none());
        assert!(!world.ini.exists());
        // larp makes the file on its first launch; with it running, nothing
        // is written; once it stops the values move.
        std::fs::create_dir_all(world.ini.parent().expect("a folder")).expect("folder");
        std::fs::write(&world.ini, fixture("\n")).expect("the file");
        let mut session = session_for(&world);
        let t0 = Instant::now();
        assert!(
            !session.tick(t0, &mut world.settings, true, &none),
            "a child runs"
        );
        assert!(session.busy());
        assert_eq!(world.settings.larp, user_values());
        assert!(!world.ini.with_file_name(BACKUP_NAME).exists());
        let larp_exe = world.settings.larp_exe.clone().expect("a larp exe");
        let running = move || vec![larp_exe.clone()];
        let t1 = t0 + Duration::from_secs(2);
        assert!(
            !session.tick(t1, &mut world.settings, false, &running),
            "larp.exe runs"
        );
        assert!(session.busy());
        let t2 = t1 + Duration::from_secs(2);
        assert!(session.tick(t2, &mut world.settings, false, &none));
        assert!(!session.busy());
        assert_eq!(world.settings.larp, LarpOptions::default());
    }

    #[test]
    fn the_session_refuses_to_write_while_larp_runs_and_polls_once_a_second() {
        let text = fixture("\n");
        let mut world = world(Some(&text));
        let mut session = session_for(&world);
        let none = || Vec::new();
        let t0 = Instant::now();
        session.tick(t0, &mut world.settings, true, &none);
        assert!(session.busy());
        assert_eq!(
            session.set("frame_rate", "60"),
            Err(IniError::Io("larp is running".into()))
        );
        assert_eq!(std::fs::read_to_string(&world.ini).expect("read"), text);
        // Inside the second nothing is looked at (the busy flag stays).
        session.tick(
            t0 + Duration::from_millis(400),
            &mut world.settings,
            false,
            &none,
        );
        assert!(session.busy());
        session.tick(
            t0 + Duration::from_millis(1100),
            &mut world.settings,
            false,
            &none,
        );
        assert!(!session.busy());
        session
            .set("frame_rate", "60")
            .expect("larp is not running");
    }

    #[test]
    fn a_vodka_of_its_home_counts_as_running_like_larp() {
        let home = PathBuf::from(r"D:\vodka");
        assert!(vodka_running_in(
            &home,
            &[PathBuf::from(r"d:\VODKA\VODKA.EXE")]
        ));
        assert!(
            vodka_running_in(&home, &[PathBuf::from(r"\\?\D:\vodka\vodka-launcher.exe")]),
            "its own launcher too, a verbatim path"
        );
        for path in [
            "vodka-continued.exe",
            "vodka-continued-launcher.exe",
            "native/vodka-native.exe",
            "native/hustler.exe",
        ] {
            let running = [home.join(path)];
            assert!(vodka_running_in(&home, &running));
            assert!(!any_other_runner_running(&home, PROGRAMS, &running));
            assert!(vodka_process_names().any(|n| path.ends_with(n)));
        }
        assert!(!vodka_running_in(&home, &[]));
        assert!(
            !vodka_running_in(
                &home,
                &[
                    PathBuf::from(r"D:\other\vodka.exe"),
                    PathBuf::from(r"D:\vodka\larp.exe"),
                ]
            ),
            "another folder's vodka.exe, or larp.exe"
        );
        // larp's own check is what it was: a vodka image is no larp.exe.
        let larp = PathBuf::from(r"D:\larp\larp.exe");
        assert!(!larp_busy(false, Some(&larp), &[home.join("vodka.exe")]));
        assert!(image_is_running(
            &larp,
            &[PathBuf::from(r"d:\LARP\larp.exe")]
        ));
    }

    #[test]
    fn the_session_does_not_write_while_vodka_runs_either() {
        let text = fixture("\n");
        let mut world = world(Some(&text));
        let vodka_home = world._root.path().join("vodka");
        std::fs::create_dir_all(&vodka_home).expect("the VODKA folder");
        std::fs::write(vodka_home.join("vodka.exe"), b"MZ").expect("a vodka");
        world.settings.vodka_home = Some(vodka_home.clone());
        let mut session = session_for(&world);
        let none = || Vec::new();
        let vodka_exe = vodka_home.join("vodka.exe");
        let running = move || vec![vodka_exe.clone()];
        let t0 = Instant::now();
        session.tick_with(t0, &mut world.settings, false, &none, &running);
        assert!(session.busy());
        assert_eq!(
            session.set("frame_rate", "60"),
            Err(IniError::Io("VODKA is running".into())),
            "it names VODKA, not larp"
        );
        assert_eq!(std::fs::read_to_string(&world.ini).expect("read"), text);
        // larp running as well: the older words stay for larp.
        let larp_exe = world.settings.larp_exe.clone().expect("a larp exe");
        let both_running = move || vec![larp_exe.clone()];
        session.tick_with(
            t0 + Duration::from_millis(1100),
            &mut world.settings,
            false,
            &both_running,
            &running,
        );
        assert_eq!(
            session.set("frame_rate", "60"),
            Err(IniError::Io("larp is running".into()))
        );
        // It ends: the next look finds the file free again.
        session.tick_with(
            t0 + Duration::from_millis(2200),
            &mut world.settings,
            false,
            &none,
            &none,
        );
        assert!(!session.busy());
        session
            .set("frame_rate", "60")
            .expect("VODKA is not running");
    }

    #[test]
    fn the_vodka_images_are_asked_only_when_vodka_is_installed() {
        let text = fixture("\n");
        let mut world = world(Some(&text));
        let mut session = session_for(&world);
        let none = || Vec::new();
        // No vodka.exe in the (temp, never made) VODKA home: the process list
        // is not read for it, so a lookup that must not run is not run.
        let must_not_run = || -> Vec<PathBuf> { panic!("VODKA is not installed") };
        session.tick_with(
            Instant::now(),
            &mut world.settings,
            false,
            &none,
            &must_not_run,
        );
        assert!(!session.busy());
        assert!(!vodka_busy(&world.settings, &must_not_run));
        // A vodka.exe image of another folder does not count once it is.
        let vodka_home = world._root.path().join("vodka");
        std::fs::create_dir_all(&vodka_home).expect("the VODKA folder");
        std::fs::write(vodka_home.join("vodka.exe"), b"MZ").expect("a vodka");
        world.settings.vodka_home = Some(vodka_home.clone());
        let other = || vec![vodka_home.join("..").join("elsewhere").join("vodka.exe")];
        assert!(!vodka_busy(&world.settings, &other));
        let own = || vec![vodka_home.join("vodka.exe")];
        assert!(vodka_busy(&world.settings, &own));
    }

    #[test]
    fn the_session_writes_one_backup_per_session_and_keeps_outside_changes() {
        let text = fixture("\n");
        let mut world = world(Some(&text));
        let mut session = session_for(&world);
        let none = || Vec::new();
        session.tick(Instant::now(), &mut world.settings, false, &none);
        session.set("frame_rate", "60").expect("set");
        let backup = world.ini.with_file_name(BACKUP_NAME);
        assert_eq!(std::fs::read_to_string(&backup).expect("backup"), text);
        // The in-game menu changes another key on disk; the launcher's next
        // write keeps it, and the backup is not made again.
        let mut outside = LarpIni::parse(&std::fs::read_to_string(&world.ini).expect("read"));
        outside.set("reflex", "on").expect("set");
        // A different length so the stamp moves even on a coarse clock.
        outside.set("gamma", "30").expect("set");
        std::fs::write(&world.ini, outside.to_text()).expect("outside write");
        session.set("upscaler", "dlss").expect("set");
        let now = LarpIni::parse(&std::fs::read_to_string(&world.ini).expect("read"));
        assert_eq!(now.get("frame_rate"), Some("60"));
        assert_eq!(now.get("reflex"), Some("on"));
        assert_eq!(now.get("gamma"), Some("30"));
        assert_eq!(now.get("upscaler"), Some("dlss"));
        assert_eq!(std::fs::read_to_string(&backup).expect("backup"), text);
        // A refused value writes nothing at all, not even the good ones.
        let before = std::fs::read_to_string(&world.ini).expect("read");
        let refused = session.set_many(&[
            ("frame_rate", "30".to_string()),
            ("reflex", "bogus".to_string()),
        ]);
        assert!(matches!(refused, Err(IniError::BadValue { .. })));
        assert_eq!(std::fs::read_to_string(&world.ini).expect("read"), before);
    }

    #[test]
    fn a_session_re_reads_the_file_when_it_changes_on_disk() {
        let text = fixture("\n");
        let mut world = world(Some(&text));
        let mut session = session_for(&world);
        let none = || Vec::new();
        let t0 = Instant::now();
        session.tick(t0, &mut world.settings, false, &none);
        assert_eq!(session.ini().and_then(|i| i.get("reflex")), Some("default"));
        let mut outside = LarpIni::parse(&text);
        outside.set("reflex", "boost").expect("set");
        std::fs::write(&world.ini, outside.to_text()).expect("outside write");
        session.tick(
            t0 + Duration::from_secs(2),
            &mut world.settings,
            false,
            &none,
        );
        assert_eq!(session.ini().and_then(|i| i.get("reflex")), Some("boost"));
        // The file vanishing drops the model.
        std::fs::remove_file(&world.ini).expect("removed");
        session.tick(
            t0 + Duration::from_secs(4),
            &mut world.settings,
            false,
            &none,
        );
        assert!(session.ini().is_none());
    }

    /// The real file, when this machine has one (run with `--ignored`):
    /// 98 options, a byte-identical round trip.
    #[test]
    #[ignore = "reads the real settings.ini of the machine"]
    fn the_real_file_parses_into_98_options() {
        let path = larp_data_dir_from(
            std::env::var_os("LARP_DATA_DIR").as_deref(),
            std::env::var_os("LOCALAPPDATA").as_deref(),
        )
        .map(|dir| dir.join("7952987A").join("settings.ini"))
        .expect("a data dir");
        let text = std::fs::read_to_string(&path).expect("the real file");
        let ini = LarpIni::parse(&text);
        assert_eq!(ini.options().len(), 98);
        assert_eq!(ini.sections().len(), 2);
        assert_eq!(ini.to_text(), text);
        assert!(ini.options().iter().all(|o| o.values.len() >= 2));
    }

    // -- the data folder of a package install ------------------------------

    /// A package install (BUILD.txt beside `bin\larp.exe`) with a settings
    /// file in its own data folder, and a game folder with its config.
    fn package_world() -> (tempfile::TempDir, Settings, PathBuf) {
        let dir = tempfile::tempdir().expect("a temp dir");
        let root = dir.path().join("larp");
        std::fs::create_dir_all(root.join("bin")).expect("bin");
        std::fs::write(root.join("bin").join("larp.exe"), b"MZ").expect("exe");
        std::fs::write(
            root.join("BUILD.txt"),
            "larp v1.1.2 [NVIDIA] - x
",
        )
        .expect("build");
        let title = root.join("data").join("7952987A");
        std::fs::create_dir_all(&title).expect("title");
        std::fs::write(
            title.join("settings.ini"),
            fixture(
                "
",
            ),
        )
        .expect("ini");
        let game = dir.path().join("Game");
        std::fs::create_dir_all(&game).expect("game");
        std::fs::write(game.join("game_scarlett_master.exe"), b"MZ").expect("exe");
        std::fs::write(
            game.join("MicrosoftGame.Config"),
            "<Game><TitleId>7952987A</TitleId></Game>",
        )
        .expect("config");
        let settings = Settings {
            larp_home: Some(root.clone()),
            game_dir: Some(game),
            ..Default::default()
        };
        (dir, settings, root)
    }

    #[test]
    fn the_data_dir_is_the_shared_folder_unless_the_environment_or_a_flag_sets_it() {
        use std::ffi::OsStr;
        let (_dir, mut settings, root) = package_world();
        let shared = PathBuf::from(r"C:\Users\x\AppData\Local\larp\data");
        // The standard folder, whatever kind of larp is in use.
        assert_eq!(larp_data_dir_for(None, Some(&shared)), Some(shared.clone()));
        // The launcher's own LARP_DATA_DIR wins; blank is no choice.
        assert_eq!(
            larp_data_dir_for(Some(OsStr::new(r"D:\mine")), Some(&shared)),
            Some(PathBuf::from(r"D:\mine"))
        );
        assert_eq!(
            larp_data_dir_for(Some(OsStr::new("")), Some(&shared)),
            Some(shared.clone())
        );
        assert_eq!(larp_data_dir_for(None, None), None);
        // From the settings (the unit tests see no environment): the shared
        // folder, a package install's own data folder no more.
        assert_eq!(
            larp_data_dir_for_settings(&settings),
            crate::settings::shared_saves_dir()
        );
        assert_ne!(
            larp_data_dir_for_settings(&settings),
            Some(root.join("data"))
        );
        // A value on the Flags tab wins; a blank value is no choice; off means
        // larp's own default, the same shared folder.
        settings
            .larp_flags
            .insert("LARP_DATA_DIR".into(), r" D:\flag ".into());
        assert_eq!(
            larp_data_dir_for_settings(&settings),
            Some(PathBuf::from(r"D:\flag"))
        );
        settings
            .larp_flags
            .insert("LARP_DATA_DIR".into(), "  ".into());
        assert_eq!(
            larp_data_dir_for_settings(&settings),
            crate::settings::shared_saves_dir()
        );
        settings
            .larp_flags
            .insert("LARP_DATA_DIR".into(), r"D:\flag".into());
        settings.larp_flags_off.insert("LARP_DATA_DIR".into());
        assert_eq!(
            larp_data_dir_for_settings(&settings),
            crate::settings::shared_saves_dir()
        );
    }

    #[test]
    fn a_session_follows_the_data_folder_the_settings_name() {
        let (_dir, mut settings, root) = package_world();
        let mut session = IniSession::new();
        let none = || Vec::new();
        let t0 = Instant::now();
        // The shared folder (nothing is made there in the unit tests): no file.
        session.tick(t0, &mut settings, false, &none);
        assert!(session.ini().is_none());
        // A data folder named on the Flags tab: its settings file is found.
        settings.larp_flags.insert(
            "LARP_DATA_DIR".into(),
            root.join("data").display().to_string(),
        );
        session.tick(t0 + Duration::from_secs(2), &mut settings, false, &none);
        assert!(session.ini().is_some(), "found in the named data folder");
        assert_eq!(
            session.path(),
            Some(
                root.join("data")
                    .join("7952987A")
                    .join("settings.ini")
                    .as_path()
            )
        );
        // Another folder: the session lets go of the file.
        settings.larp_flags.insert(
            "LARP_DATA_DIR".into(),
            root.join("elsewhere").display().to_string(),
        );
        session.tick(t0 + Duration::from_secs(4), &mut settings, false, &none);
        assert!(session.ini().is_none());
        // Back: found again.
        settings.larp_flags.insert(
            "LARP_DATA_DIR".into(),
            root.join("data").display().to_string(),
        );
        session.tick(t0 + Duration::from_secs(6), &mut settings, false, &none);
        assert!(session.ini().is_some());
    }

    #[test]
    fn port_running_helpers_distinguish_own_install_from_other_runners() {
        let own = PathBuf::from(r"C:\Emu\darner");
        assert!(!any_runner_running(&[]));
        let own_only = vec![PathBuf::from(r"\\?\c:/emu/darner/DARNER.EXE")];
        assert!(any_runner_running(&own_only));
        assert!(!any_other_runner_running(&own, &["darner.exe"], &own_only));

        let larp_amd_own = PathBuf::from(r"C:\Emu\larp-amd");
        let bin_only = vec![PathBuf::from(r"C:\Emu\larp-amd\bin\larp.exe")];
        assert!(!any_other_runner_running(
            &larp_amd_own,
            &["larp.exe"],
            &bin_only
        ));

        let with_other = vec![
            PathBuf::from(r"C:\Emu\darner\darner.exe"),
            PathBuf::from(r"D:\Other\MiniXS.exe"),
        ];
        assert!(any_other_runner_running(&own, &["darner.exe"], &with_other));
    }

    #[test]
    fn parse_values_line_recognizes_both_larp_and_darner_env_overrides() {
        let (_, _, larp_env) = parse_values_line("default, on, off. LARP_FOO wins over it.");
        assert_eq!(larp_env.as_deref(), Some("LARP_FOO"));
        let (_, _, darner_env) =
            parse_values_line("default, on, off. DARNER_REFLECTION_QUALITY wins over it.");
        assert_eq!(
            darner_env.as_deref(),
            Some("DARNER_REFLECTION_QUALITY")
        );
    }

    #[test]
    fn tick_port_polls_given_data_dir_and_tracks_running_without_larp_migration() {
        let text = fixture("\n");
        let w = world(Some(&text));
        let port_data = w._root.path().join("darner_data");
        let title = port_data.join("7952987A");
        std::fs::create_dir_all(&title).expect("port title");
        let darner_ini = title.join("settings.ini");
        std::fs::write(
            &darner_ini,
            "[picture]\n; Frame rate\n; Values: default, 60. DARNER_FRAME_RATE wins over it.\nframe_rate = 60\n",
        )
        .expect("darner ini");

        let mut session = IniSession::new();
        let t0 = Instant::now();
        let game_exe = w.settings.resolved_game_exe();
        session.tick_port(t0, game_exe.as_deref(), &port_data, false);
        assert!(!session.busy());
        assert_eq!(session.path(), Some(darner_ini.as_path()));
        let parsed = session.ini().expect("parsed darner ini");
        assert_eq!(parsed.get("frame_rate"), Some("60"));
        assert_eq!(
            parsed.option("frame_rate").and_then(|o| o.env.as_deref()),
            Some("DARNER_FRAME_RATE")
        );

        // Changing port_running immediately sets busy and blocks writes.
        session.tick_port(t0 + Duration::from_millis(10), game_exe.as_deref(), &port_data, true);
        assert!(session.busy());
        assert!(session.set("frame_rate", "default").is_err());

        // Switching data_dir resets immediately without waiting for POLL_EVERY.
        let other = w._root.path().join("other_port_data");
        session.tick_port(t0 + Duration::from_millis(20), game_exe.as_deref(), &other, false);
        assert!(session.ini().is_none());
    }
}
