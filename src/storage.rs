use crate::core::{CoreEvent, Persisted, SessionRecord, TimerConfig};
use anyhow::Context;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    #[serde(default = "uuid::Uuid::new_v4")]
    pub id: uuid::Uuid,
    pub name: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    #[serde(default)]
    pub target_pomodoros: Option<u32>,
    #[serde(default)]
    pub completed: bool,
    /// Due date, read from the task's note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<chrono::NaiveDate>,
    /// The note this task is synced from, when notes sync owns it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<TaskSource>,
}

/// The folder for tasks that do not come from a note.
pub const OTHER_SUBJECT: &str = "Other";

impl Task {
    /// The subject this task belongs to: the title of its note (`Math.md` is "Math"), or
    /// [`OTHER_SUBJECT`] for tasks created in Pomotui.
    pub fn subject(&self) -> String {
        self.source
            .as_ref()
            .and_then(|source| source.file.file_stem())
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| OTHER_SUBJECT.to_string())
    }
}

/// Where a synced task lives in the notes folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSource {
    pub file: PathBuf,
    /// Zero-based line of the checkbox when last synced; a hint, since notes change.
    pub line: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceConfig {
    pub theme: String,
    pub icon_mode: String,
    pub compact_mode: bool,
    pub custom_theme: crate::themes::CustomPalette,
}
impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            theme: "catppuccin-mocha".into(),
            icon_mode: "unicode".into(),
            compact_mode: false,
            custom_theme: crate::themes::CustomPalette::default(),
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationConfig {
    pub enabled: bool,
    pub countdown_warnings: bool,
    pub urgency: String,
    pub sound_enabled: bool,
    /// Ring the terminal bell from open TUI windows when a session completes.
    pub terminal_bell: bool,
}
impl Default for NotificationConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            countdown_warnings: true,
            urgency: "normal".into(),
            sound_enabled: false,
            terminal_bell: false,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioConfig {
    pub volume: u8,
    pub work_complete: Option<String>,
    pub break_complete: Option<String>,
    pub long_break_complete: Option<String>,
}
impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            volume: 80,
            work_complete: None,
            break_complete: None,
            long_break_complete: None,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct HookConfig {
    pub on_session_start: Option<String>,
    pub on_work_complete: Option<String>,
    pub on_break_complete: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IdleDetectionConfig {
    pub enabled: bool,
    pub pause_after_minutes: u32,
    pub resume_after_idle: bool,
}
impl Default for IdleDetectionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            pause_after_minutes: 10,
            resume_after_idle: false,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GoalsConfig {
    pub daily_pomodoros: u32,
    pub daily_focus_minutes: u32,
    pub weekly_pomodoros: u32,
}
impl Default for GoalsConfig {
    fn default() -> Self {
        Self {
            daily_pomodoros: 8,
            daily_focus_minutes: 200,
            weekly_pomodoros: 40,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyBindingsConfig {
    pub toggle: String,
    pub reset: String,
    pub skip: String,
    pub next: String,
    pub work: String,
    pub short_break: String,
    pub long_break: String,
    pub tasks: String,
    pub history: String,
    pub statistics: String,
    pub settings: String,
    pub help: String,
    pub quit: String,
    #[serde(default)]
    pub extra: std::collections::BTreeMap<String, String>,
}
fn discard_legacy_settings_bindings(bindings: &mut KeyBindingsConfig) {
    bindings
        .extra
        .retain(|action, _| !action.starts_with("settings_"));
}
impl Default for KeyBindingsConfig {
    fn default() -> Self {
        let extra = [
            ("nav_back", "esc"),
            ("nav_next", "tab"),
            ("nav_previous", "backtab"),
            ("zen", "f"),
            ("move_up", "up"),
            ("move_down", "down"),
            ("select", "enter"),
            ("task_add", "a"),
            ("task_rename", "r"),
            ("task_delete", "d"),
            ("task_complete", "x"),
            ("task_target", "g"),
            ("task_filter", "f"),
            ("task_sort", "o"),
            ("history_filter", "f"),
            ("history_delete", "d"),
            ("task_switch", "/"),
        ]
        .into_iter()
        .map(|(action, key)| (action.to_string(), key.to_string()))
        .collect();
        Self {
            toggle: "space".into(),
            reset: "r".into(),
            skip: "s".into(),
            next: "n".into(),
            work: "w".into(),
            short_break: "b".into(),
            long_break: "l".into(),
            tasks: "t".into(),
            history: "h".into(),
            statistics: "d".into(),
            settings: "c".into(),
            help: "?".into(),
            quit: "q".into(),
            extra,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AppConfig {
    pub timer: TimerConfig,
    pub appearance: AppearanceConfig,
    pub notifications: NotificationConfig,
    pub audio: AudioConfig,
    pub hooks: HookConfig,
    pub idle_detection: IdleDetectionConfig,
    pub goals: GoalsConfig,
    pub keybindings: KeyBindingsConfig,
    pub notes_sync: crate::notes::NotesSyncConfig,
}
impl AppConfig {
    pub fn validate(&self) -> anyhow::Result<()> {
        self.timer.validate()?;
        anyhow::ensure!(
            crate::themes::valid_name(&self.appearance.theme),
            "unknown appearance theme"
        );
        anyhow::ensure!(
            matches!(
                self.appearance.icon_mode.as_str(),
                "nerd-font" | "unicode" | "ascii"
            ),
            "icon_mode must be nerd-font, unicode, or ascii"
        );
        anyhow::ensure!(
            matches!(
                self.notifications.urgency.as_str(),
                "low" | "normal" | "critical"
            ),
            "notification urgency must be low, normal, or critical"
        );
        anyhow::ensure!(self.audio.volume <= 100, "audio volume must be 0..=100");
        anyhow::ensure!(
            (1..=240).contains(&self.idle_detection.pause_after_minutes),
            "idle pause threshold must be 1..=240 minutes"
        );
        anyhow::ensure!(
            self.goals.daily_pomodoros > 0
                && self.goals.daily_focus_minutes > 0
                && self.goals.weekly_pomodoros > 0,
            "daily goals must be greater than zero"
        );
        self.appearance.custom_theme.validate()?;
        let keys = [
            &self.keybindings.toggle,
            &self.keybindings.reset,
            &self.keybindings.skip,
            &self.keybindings.next,
            &self.keybindings.work,
            &self.keybindings.short_break,
            &self.keybindings.long_break,
            &self.keybindings.tasks,
            &self.keybindings.history,
            &self.keybindings.statistics,
            &self.keybindings.settings,
            &self.keybindings.help,
            &self.keybindings.quit,
        ];
        let mut unique = std::collections::HashSet::new();
        for key in keys {
            let normalized = key.to_ascii_lowercase();
            anyhow::ensure!(
                valid_key_name(&normalized),
                "keyboard bindings must use a single ASCII key or a supported key name"
            );
            anyhow::ensure!(
                unique.insert(normalized),
                "keyboard bindings must be unique"
            );
        }
        let mut groups: std::collections::HashMap<&str, std::collections::HashSet<String>> =
            std::collections::HashMap::new();
        let known_extra: std::collections::HashSet<String> =
            KeyBindingsConfig::default().extra.into_keys().collect();
        for (action, key) in &self.keybindings.extra {
            anyhow::ensure!(
                known_extra.contains(action),
                "unknown keyboard action '{action}'"
            );
            let group = if action.starts_with("task_") {
                "task"
            } else if action.starts_with("history_") {
                "history"
            } else if action.starts_with("nav_")
                || action.starts_with("move_")
                || action == "select"
                || action == "zen"
            {
                "navigation"
            } else {
                anyhow::bail!("unknown keyboard action '{action}'");
            };
            let normalized = key.to_ascii_lowercase();
            anyhow::ensure!(
                valid_key_name(&normalized),
                "keyboard bindings must use a single ASCII key or a supported key name"
            );
            anyhow::ensure!(
                groups.entry(group).or_default().insert(normalized),
                "keyboard bindings must be unique within each screen"
            );
        }
        let quit = self.keybindings.quit.to_ascii_lowercase();
        let other_base = [
            &self.keybindings.toggle,
            &self.keybindings.reset,
            &self.keybindings.skip,
            &self.keybindings.next,
            &self.keybindings.work,
            &self.keybindings.short_break,
            &self.keybindings.long_break,
            &self.keybindings.tasks,
            &self.keybindings.history,
            &self.keybindings.statistics,
            &self.keybindings.settings,
            &self.keybindings.help,
        ];
        anyhow::ensure!(
            !other_base.iter().any(|key| key.eq_ignore_ascii_case(&quit))
                && !self
                    .keybindings
                    .extra
                    .values()
                    .any(|key| key.eq_ignore_ascii_case(&quit)),
            "quit binding conflicts with another shortcut"
        );
        // Global navigation/zen keys must not collide with dashboard actions or with each
        // other. Screen-local actions are validated per-screen above, so `zen = "f"` may
        // coexist with the settings screen's auto-transition "f".
        let mut global_navigation = std::collections::HashSet::new();
        for action in ["nav_back", "nav_next", "nav_previous", "zen"] {
            let Some(key) = self.keybindings.extra.get(action) else {
                continue;
            };
            anyhow::ensure!(
                !other_base.iter().any(|base| base.eq_ignore_ascii_case(key)),
                "global navigation binding conflicts with another shortcut"
            );
            anyhow::ensure!(
                global_navigation.insert(key.to_ascii_lowercase()),
                "global navigation bindings must be unique"
            );
        }
        for (screen, actions) in [
            (
                "task",
                [
                    "move_up",
                    "move_down",
                    "select",
                    "task_add",
                    "task_rename",
                    "task_delete",
                    "task_complete",
                    "task_target",
                    "task_filter",
                    "task_sort",
                ]
                .as_slice(),
            ),
            (
                "history",
                ["move_up", "move_down", "history_filter", "history_delete"].as_slice(),
            ),
            ("settings", ["move_up", "move_down", "select"].as_slice()),
        ] {
            let mut used = std::collections::HashSet::new();
            for action in actions {
                if let Some(key) = self.keybindings.extra.get(*action) {
                    anyhow::ensure!(
                        used.insert(key.to_ascii_lowercase()),
                        "keyboard bindings conflict on the {screen} screen"
                    );
                }
            }
        }
        Ok(())
    }
}

fn valid_key_name(key: &str) -> bool {
    matches!(
        key,
        "space"
            | "esc"
            | "escape"
            | "tab"
            | "backtab"
            | "enter"
            | "up"
            | "down"
            | "left"
            | "right"
            | "home"
            | "end"
            | "pageup"
            | "pagedown"
    ) || (key.len() == 1 && key.as_bytes()[0].is_ascii_graphic())
}

pub fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("pomotui")
}
pub fn data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("pomotui")
}
pub fn state_dir() -> PathBuf {
    dirs::state_dir()
        .unwrap_or_else(|| dirs::data_local_dir().unwrap_or_else(|| PathBuf::from(".")))
        .join("pomotui")
}
fn atomic<T: Serialize>(path: &PathBuf, value: &T) -> anyhow::Result<()> {
    if let Some(p) = path.parent() {
        private_dir(p)?;
    }
    let temp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    private_file(&temp)?;
    file.write_all(&serde_json::to_vec_pretty(value)?)?;
    file.sync_all()?;
    drop(file);
    fs::rename(temp, path)?;
    if let Some(parent) = path.parent()
        && let Ok(dir) = fs::File::open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}
fn read<T: DeserializeOwned>(p: &PathBuf) -> anyhow::Result<Option<T>> {
    if !p.exists() {
        return Ok(None);
    }
    match serde_json::from_slice(&fs::read(p)?) {
        Ok(v) => Ok(Some(v)),
        Err(e) => {
            let backup = p.with_extension(format!("corrupt-{}", chrono::Utc::now().timestamp()));
            let _ = fs::rename(p, backup);
            tracing::warn!(path=%p.display(),%e,"corrupt Pomotui data moved aside; using empty data");
            Ok(None)
        }
    }
}
/// Exclusive ownership of the authoritative timer engine.
///
/// Standalone TUIs and daemons both hold this lock for their lifetime. TUI clients which attach
/// to a daemon do not acquire it. Unix `flock` is tied to the open file description, so the lock
/// is released automatically when the owning process exits, even after a crash.
pub struct EngineLock(fs::File);
impl Drop for EngineLock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(std::os::fd::AsRawFd::as_raw_fd(&self.0), libc::LOCK_UN);
        }
    }
}

fn try_engine_lock_at(path: &Path) -> anyhow::Result<Option<EngineLock>> {
    if let Some(parent) = path.parent() {
        private_dir(parent)?;
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    private_file(path)?;
    if unsafe {
        libc::flock(
            std::os::fd::AsRawFd::as_raw_fd(&file),
            libc::LOCK_EX | libc::LOCK_NB,
        )
    } != 0
    {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::EWOULDBLOCK) {
            return Ok(None);
        }
        return Err(error.into());
    }
    // The lock file is informational only: flock, not the PID, decides ownership.
    file.set_len(0)?;
    file.write_all(std::process::id().to_string().as_bytes())?;
    file.sync_all()?;
    Ok(Some(EngineLock(file)))
}

/// Try to become the process which owns the one authoritative timer engine.
pub fn try_engine_lock() -> anyhow::Result<Option<EngineLock>> {
    try_engine_lock_at(&state_dir().join("engine.lock"))
}

/// Best-effort PID of the current engine owner, used only for a helpful error message.
pub fn engine_lock_owner() -> Option<u32> {
    fs::read_to_string(state_dir().join("engine.lock"))
        .ok()
        .and_then(|value| value.trim().parse().ok())
}

struct FileLock(fs::File);
impl Drop for FileLock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(std::os::fd::AsRawFd::as_raw_fd(&self.0), libc::LOCK_UN);
        }
    }
}
fn lock(path: &Path) -> anyhow::Result<FileLock> {
    if let Some(parent) = path.parent() {
        private_dir(parent)?;
    }
    let lock_path = path.with_extension("lock");
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)?;
    private_file(&lock_path)?;
    if unsafe { libc::flock(std::os::fd::AsRawFd::as_raw_fd(&file), libc::LOCK_EX) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(FileLock(file))
}
fn private_dir(path: &Path) -> anyhow::Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}
fn private_file(path: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}
pub fn load_config() -> anyhow::Result<TimerConfig> {
    Ok(load_app_config()?.timer)
}
pub fn load_app_config() -> anyhow::Result<AppConfig> {
    let p = config_dir().join("config.toml");
    if !p.exists() {
        return Ok(AppConfig::default());
    }
    let parsed = (|| {
        let s = fs::read_to_string(&p).context("reading configuration")?;
        let value: toml::Value = toml::from_str(&s)?;
        let mut c: AppConfig = if value.get("timer").is_some() {
            value.try_into()?
        } else {
            AppConfig {
                timer: value.try_into()?,
                ..Default::default()
            }
        };
        for (action, key) in KeyBindingsConfig::default().extra {
            c.keybindings.extra.entry(action).or_insert(key);
        }
        // Settings are selected and edited in the TUI now, so old per-setting shortcut
        // bindings are harmless but no longer part of the keybinding schema.
        discard_legacy_settings_bindings(&mut c.keybindings);
        c.validate()?;
        Ok::<_, anyhow::Error>(c)
    })();
    match parsed {
        Ok(c) => Ok(c),
        Err(error) => {
            let backup =
                p.with_extension(format!("toml.corrupt-{}", chrono::Utc::now().timestamp()));
            let _ = fs::rename(&p, backup);
            tracing::warn!(%error,"invalid Pomotui configuration moved aside; using defaults");
            Ok(AppConfig::default())
        }
    }
}
pub fn save_state(p: &Persisted) -> anyhow::Result<()> {
    atomic(&state_dir().join("timer.json"), p)
}
pub fn load_state() -> anyhow::Result<Option<Persisted>> {
    read(&state_dir().join("timer.json"))
}
pub fn socket_path() -> PathBuf {
    state_dir().join("pomotui.sock")
}
pub fn save_config(c: &TimerConfig) -> anyhow::Result<()> {
    let mut app = load_app_config().unwrap_or_default();
    app.timer = c.clone();
    save_app_config(&app)
}
pub fn save_app_config(c: &AppConfig) -> anyhow::Result<()> {
    c.validate()?;
    if let Some(p) = config_dir().parent() {
        fs::create_dir_all(p)?;
    }
    let path = config_dir().join("config.toml");
    private_dir(&config_dir())?;
    let _guard = lock(&path)?;
    if path.exists() {
        fs::copy(
            &path,
            path.with_extension(format!("toml.bak-{}", chrono::Utc::now().timestamp())),
        )?;
    }
    let tmp = path.with_extension(format!("toml.tmp-{}", uuid::Uuid::new_v4()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    private_file(&tmp)?;
    file.write_all(toml::to_string_pretty(c)?.as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(tmp, path)?;
    if let Ok(directory) = fs::File::open(config_dir()) {
        let _ = directory.sync_all();
    }
    Ok(())
}
pub fn tasks() -> anyhow::Result<Vec<Task>> {
    Ok(read(&data_dir().join("tasks.json"))?.unwrap_or_default())
}
pub fn add_task(name: String) -> anyhow::Result<()> {
    let name = name.trim().to_string();
    anyhow::ensure!(!name.is_empty(), "task name cannot be empty");
    let path = data_dir().join("tasks.json");
    let _guard = lock(&path)?;
    let mut tasks: Vec<Task> = read(&path)?.unwrap_or_default();
    anyhow::ensure!(
        !tasks
            .iter()
            .any(|task| task.name.eq_ignore_ascii_case(&name)),
        "task already exists"
    );
    tasks.push(Task {
        id: uuid::Uuid::new_v4(),
        name,
        source: None,
        due: None,
        created_at: chrono::Utc::now(),
        target_pomodoros: None,
        completed: false,
    });
    atomic(&path, &tasks)
}
fn mutate_task<F>(name: &str, f: F) -> anyhow::Result<()>
where
    F: FnOnce(&mut Task) -> anyhow::Result<()>,
{
    let path = data_dir().join("tasks.json");
    let _guard = lock(&path)?;
    let mut list: Vec<Task> = read(&path)?.unwrap_or_default();
    let task = list
        .iter_mut()
        .find(|t| t.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| anyhow::anyhow!("no task named '{name}'"))?;
    f(task)?;
    atomic(&path, &list)
}
pub fn rename_task(old: &str, new: String) -> anyhow::Result<()> {
    refuse_note_edit(old, "rename")?;
    let name = new.trim().to_string();
    anyhow::ensure!(!name.is_empty(), "task name cannot be empty");
    let path = data_dir().join("tasks.json");
    let _guard = lock(&path)?;
    let mut list: Vec<Task> = read(&path)?.unwrap_or_default();
    // A task may be renamed to a different capitalization of its own name.
    anyhow::ensure!(
        !list
            .iter()
            .any(|t| t.name.eq_ignore_ascii_case(&name) && !t.name.eq_ignore_ascii_case(old)),
        "task already exists"
    );
    let task = list
        .iter_mut()
        .find(|t| t.name.eq_ignore_ascii_case(old))
        .ok_or_else(|| anyhow::anyhow!("no task named '{old}'"))?;
    let canonical_old = task.name.clone();
    let canonical_new = name.clone();
    task.name = name;
    atomic(&path, &list)?;
    relabel_history(&canonical_old, &canonical_new)
}
/// The note that owns `name`, when notes sync is on and the task came from a note.
fn note_source(name: &str) -> anyhow::Result<Option<TaskSource>> {
    if !load_app_config()?.notes_sync.enabled {
        return Ok(None);
    }
    Ok(tasks()?
        .into_iter()
        .find(|task| task.name.eq_ignore_ascii_case(name))
        .and_then(|task| task.source))
}

fn refuse_note_edit(name: &str, action: &str) -> anyhow::Result<()> {
    if let Some(source) = note_source(name)? {
        anyhow::bail!(
            "\"{name}\" comes from {}; {action} it in your notes",
            source.file.file_name().unwrap_or_default().to_string_lossy()
        );
    }
    Ok(())
}

/// Applies a notes scan to the task list: links or adds every note task, mirrors completion and
/// targets from the notes, and removes synced tasks whose checkbox no longer exists. Local
/// tasks are never removed; a local task with the same name as a note task becomes linked.
pub fn merge_note_tasks(found: &[crate::notes::NoteTask]) -> anyhow::Result<crate::notes::SyncReport> {
    let path = data_dir().join("tasks.json");
    let _guard = lock(&path)?;
    let mut list: Vec<Task> = read(&path)?.unwrap_or_default();
    let mut report = crate::notes::SyncReport {
        tasks: found.len(),
        ..Default::default()
    };
    let saved = list.clone();
    let mut seen = std::collections::HashSet::new();
    for note in found {
        seen.insert(note.name.to_ascii_lowercase());
        let source = Some(TaskSource {
            file: note.file.clone(),
            line: note.line,
        });
        match list
            .iter_mut()
            .find(|task| task.name.eq_ignore_ascii_case(&note.name))
        {
            Some(task) => {
                let target = note.target.or(task.target_pomodoros);
                let content_changed = task.completed != note.done
                    || task.target_pomodoros != target
                    || task.due != note.due
                    || task.source.as_ref().map(|source| &source.file) != Some(&note.file);
                if content_changed {
                    report.updated += 1;
                }
                if content_changed || task.source != source {
                    task.completed = note.done;
                    task.target_pomodoros = target;
                    task.due = note.due;
                    task.source = source;
                }
            }
            None => {
                report.added += 1;
                list.push(Task {
                    id: uuid::Uuid::new_v4(),
                    name: note.name.clone(),
                    created_at: chrono::Utc::now(),
                    target_pomodoros: note.target,
                    completed: note.done,
                    due: note.due,
                    source,
                });
            }
        }
    }
    // A synced task that vanished while a new one appeared on the same line of the same note
    // was edited in place: keep its identity and Pomodoro history under the new name.
    let gone: Vec<usize> = (0..list.len())
        .filter(|index| {
            let task = &list[*index];
            task.source.is_some() && !seen.contains(&task.name.to_ascii_lowercase())
        })
        .collect();
    let mut renamed_away = Vec::new();
    for index in gone {
        let old_source = list[index].source.clone();
        let fresh: Vec<usize> = (0..list.len())
            .filter(|candidate| {
                *candidate != index
                    && list[*candidate].source == old_source
                    && !current_names_had(&saved, &list[*candidate].name)
            })
            .collect();
        let [replacement] = fresh[..] else {
            continue;
        };
        let old = list[index].clone();
        let new = &mut list[replacement];
        new.id = old.id;
        new.created_at = old.created_at;
        if new.target_pomodoros.is_none() {
            new.target_pomodoros = old.target_pomodoros;
        }
        report.renamed.push((old.name.clone(), new.name.clone()));
        report.added = report.added.saturating_sub(1);
        renamed_away.push(index);
    }
    for index in renamed_away.into_iter().rev() {
        list.remove(index);
    }
    let before = list.len();
    list.retain(|task| task.source.is_none() || seen.contains(&task.name.to_ascii_lowercase()));
    report.removed = before - list.len();
    let current: Vec<Task> = read(&path)?.unwrap_or_default();
    if serde_json::to_value(&current)? != serde_json::to_value(&list)? {
        atomic(&path, &list)?;
    }
    for (old, new) in &report.renamed {
        relabel_history(old, new)?;
    }
    Ok(report)
}

/// Whether the saved list (before this merge) already had a task with this name.
fn current_names_had(saved: &[Task], name: &str) -> bool {
    saved.iter().any(|task| task.name.eq_ignore_ascii_case(name))
}

/// History stores a display name rather than a task foreign key; keep task analytics linked
/// after a rename by updating matching historical labels under the history file lock.
fn relabel_history(old: &str, new: &str) -> anyhow::Result<()> {
    let history_path = data_dir().join("history.json");
    let _history_guard = lock(&history_path)?;
    let mut records: Vec<SessionRecord> = read(&history_path)?.unwrap_or_default();
    let mut changed = false;
    for record in &mut records {
        if record
            .task
            .as_deref()
            .is_some_and(|task| task.eq_ignore_ascii_case(old))
        {
            record.task = Some(new.to_string());
            changed = true;
        }
    }
    if changed {
        atomic(&history_path, &records)?;
    }
    Ok(())
}

pub fn complete_task(name: &str, completed: bool) -> anyhow::Result<()> {
    // The note stays the source of truth: tick it first, then mirror the change locally.
    if let Some(source) = note_source(name)? {
        let canonical = tasks()?
            .into_iter()
            .find(|task| task.name.eq_ignore_ascii_case(name))
            .map(|task| task.name)
            .unwrap_or_else(|| name.to_string());
        crate::notes::set_checkbox(&source, &canonical, completed)?;
    }
    mutate_task(name, |task| {
        task.completed = completed;
        Ok(())
    })
}
pub fn target_task(name: &str, target: u32) -> anyhow::Result<()> {
    anyhow::ensure!(target > 0, "target must be greater than zero");
    // A note task's target lives in its note as 🍅 N; write it there so the next sync keeps it.
    if let Some(source) = note_source(name)? {
        let canonical = tasks()?
            .into_iter()
            .find(|task| task.name.eq_ignore_ascii_case(name))
            .map(|task| task.name)
            .unwrap_or_else(|| name.to_string());
        crate::notes::set_target(&source, &canonical, Some(target))?;
    }
    mutate_task(name, |task| {
        task.target_pomodoros = Some(target);
        Ok(())
    })
}
pub fn delete_task(name: &str) -> anyhow::Result<()> {
    refuse_note_edit(name, "delete")?;
    let path = data_dir().join("tasks.json");
    let _guard = lock(&path)?;
    let mut list: Vec<Task> = read(&path)?.unwrap_or_default();
    let before = list.len();
    list.retain(|task| !task.name.eq_ignore_ascii_case(name));
    anyhow::ensure!(list.len() != before, "no task named '{name}'");
    atomic(&path, &list)
}
pub fn record_session(record: &SessionRecord) -> anyhow::Result<()> {
    record_session_once(record).map(|_| ())
}
pub fn record_session_once(record: &SessionRecord) -> anyhow::Result<bool> {
    record_session_file(&data_dir().join("history.json"), record)
}
fn record_session_file(path: &Path, record: &SessionRecord) -> anyhow::Result<bool> {
    let _guard = lock(path)?;
    let mut records: Vec<SessionRecord> = read(&path.to_path_buf())?.unwrap_or_default();
    if !records
        .iter()
        .any(|item| item.session_id == record.session_id)
    {
        records.push(record.clone());
        atomic(&path.to_path_buf(), &records)?;
        Ok(true)
    } else {
        Ok(false)
    }
}
pub fn history() -> anyhow::Result<Vec<SessionRecord>> {
    Ok(read(&data_dir().join("history.json"))?.unwrap_or_default())
}
/// Removes one recorded session. Returns false when no session has that id.
pub fn delete_session(session_id: uuid::Uuid) -> anyhow::Result<bool> {
    delete_session_file(&data_dir().join("history.json"), session_id)
}
fn delete_session_file(path: &Path, session_id: uuid::Uuid) -> anyhow::Result<bool> {
    let _guard = lock(path)?;
    let mut records: Vec<SessionRecord> = read(&path.to_path_buf())?.unwrap_or_default();
    let before = records.len();
    records.retain(|record| record.session_id != session_id);
    if records.len() == before {
        return Ok(false);
    }
    atomic(&path.to_path_buf(), &records)?;
    Ok(true)
}
pub fn clear_history() -> anyhow::Result<()> {
    let path = data_dir().join("history.json");
    let _guard = lock(&path)?;
    atomic(&path, &Vec::<SessionRecord>::new())
}
pub fn import_config(path: &std::path::Path) -> anyhow::Result<()> {
    let source = fs::read_to_string(path)?;
    let value: toml::Value = toml::from_str(&source)?;
    let mut config: AppConfig = if value.get("timer").is_some() {
        value.try_into()?
    } else {
        AppConfig {
            timer: value.try_into()?,
            ..Default::default()
        }
    };
    discard_legacy_settings_bindings(&mut config.keybindings);
    save_app_config(&config)
}
pub fn record_event(event: CoreEvent) -> anyhow::Result<bool> {
    match event {
        CoreEvent::SessionCompleted { record }
        | CoreEvent::SessionSkipped { record }
        | CoreEvent::SessionInterrupted { record }
        | CoreEvent::SessionAbandoned { record } => record_session_once(&record),
        _ => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_sectioned_and_legacy_timer_configuration() {
        let nested: AppConfig =
            toml::from_str("[timer]\nwork_minutes=30\n[appearance]\ntheme='nord'\n").unwrap();
        assert_eq!(nested.timer.work_minutes, 30);
        assert_eq!(nested.appearance.theme, "nord");
        nested.validate().unwrap();
        let legacy: TimerConfig = toml::from_str("work_minutes=40\n").unwrap();
        assert_eq!(legacy.work_minutes, 40);
    }
    #[test]
    fn older_audio_configuration_defaults_long_break_sound() {
        let config: AppConfig = toml::from_str(
            "[audio]\nvolume=55\nwork_complete='work.wav'\nbreak_complete='break.wav'\n",
        )
        .unwrap();
        assert_eq!(config.audio.volume, 55);
        assert_eq!(config.audio.long_break_complete, None);
    }
    #[test]
    fn countdown_warning_thresholds_are_validated() {
        let mut config = AppConfig::default();
        config.timer.countdown_warning_seconds = vec![600, 120, 30];
        config.validate().unwrap();
        config.timer.countdown_warning_seconds = vec![30, 30];
        assert!(config.validate().is_err());
        config.timer.countdown_warning_seconds = vec![0];
        assert!(config.validate().is_err());
    }
    #[test]
    fn legacy_per_setting_shortcuts_are_discarded() {
        let mut bindings = KeyBindingsConfig::default();
        bindings.extra.insert("settings_theme".into(), "c".into());
        bindings.extra.insert("settings_icons".into(), "i".into());
        discard_legacy_settings_bindings(&mut bindings);
        assert!(!bindings.extra.contains_key("settings_theme"));
        assert!(!bindings.extra.contains_key("settings_icons"));
        assert!(bindings.extra.contains_key("move_up"));
    }

    #[test]
    fn old_task_records_receive_defaults() {
        let value = serde_json::json!({"name":"Read","created_at":"2026-11-15T12:00:00Z"});
        let task: Task = serde_json::from_value(value).unwrap();
        assert_eq!(task.name, "Read");
        assert!(!task.completed);
        assert!(task.target_pomodoros.is_none());
    }
    #[test]
    fn custom_theme_colors_are_validated() {
        let mut config = AppConfig::default();
        config.appearance.theme = "custom".into();
        config.appearance.custom_theme.accent = "#12abef".into();
        config.validate().unwrap();
        config.appearance.custom_theme.accent = "red".into();
        assert!(config.validate().is_err());
    }
    #[test]
    fn engine_lock_is_exclusive_and_released_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("engine.lock");
        let first = try_engine_lock_at(&path)
            .unwrap()
            .expect("first engine lock should be granted");
        assert!(try_engine_lock_at(&path).unwrap().is_none());
        drop(first);
        assert!(try_engine_lock_at(&path).unwrap().is_some());
    }

    #[test]
    fn session_history_is_atomic_and_idempotent_by_session_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        let record = SessionRecord {
            session_id: uuid::Uuid::new_v4(),
            session: crate::core::SessionKind::Work,
            started_at: Some(chrono::Utc::now()),
            ended_at: chrono::Utc::now(),
            actual_duration_seconds: 1_500,
            configured_duration_seconds: 1_500,
            outcome: crate::core::SessionOutcome::Completed,
            task: Some("Read".into()),
        };
        assert!(record_session_file(&path, &record).unwrap());
        assert!(!record_session_file(&path, &record).unwrap());
        let stored: Vec<SessionRecord> = read(&path.to_path_buf()).unwrap().unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].session_id, record.session_id);
    }
    #[test]
    fn a_single_session_can_be_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        let make = |task: &str| SessionRecord {
            session_id: uuid::Uuid::new_v4(),
            session: crate::core::SessionKind::Work,
            started_at: Some(chrono::Utc::now()),
            ended_at: chrono::Utc::now(),
            actual_duration_seconds: 1_500,
            configured_duration_seconds: 1_500,
            outcome: crate::core::SessionOutcome::Completed,
            task: Some(task.into()),
        };
        let (keep, gone) = (make("Keep"), make("Gone"));
        record_session_file(&path, &keep).unwrap();
        record_session_file(&path, &gone).unwrap();
        assert!(delete_session_file(&path, gone.session_id).unwrap());
        assert!(!delete_session_file(&path, gone.session_id).unwrap());
        let stored: Vec<SessionRecord> = read(&path.to_path_buf()).unwrap().unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].session_id, keep.session_id);
    }
    #[test]
    fn keybindings_are_validated_and_conflicts_are_rejected() {
        let mut config = AppConfig::default();
        config.keybindings.toggle = "space".into();
        config.validate().unwrap();
        config.keybindings.quit = "SPACE".into();
        assert!(config.validate().is_err());
        config.keybindings.quit = "é".into();
        assert!(config.validate().is_err());
        config = AppConfig::default();
        config
            .keybindings
            .extra
            .insert("task_add".into(), "z".into());
        config
            .keybindings
            .extra
            .insert("task_sort".into(), "z".into());
        assert!(config.validate().is_err());
        config.keybindings.extra.remove("task_sort");
        config
            .keybindings
            .extra
            .insert("settings_made_up".into(), "z".into());
        assert!(config.validate().is_err());
    }
}
