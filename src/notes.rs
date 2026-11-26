//! Two-way task sync with a folder of Markdown notes (Obsidian, Logseq in Markdown mode, or any
//! app that stores tasks as Markdown checkboxes).
//!
//! Every checkbox line in the configured folder or file becomes a Pomotui task:
//!
//! ```markdown
//! - [ ] Write report
//! - [x] Read chapter 4 🍅 3
//! - [ ] Refactor parser [pomodoros:: 6]
//! ```
//!
//! `[x]` marks a task complete. An optional `🍅 N` or Dataview-style `[pomodoros:: N]` sets the
//! Pomodoro target. Completing or reopening a synced task in Pomotui rewrites only the one status
//! character inside that checkbox; every other byte of the note is preserved.

use crate::storage::TaskSource;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    hash::{Hash, Hasher},
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct NotesSyncConfig {
    pub enabled: bool,
    /// A folder (searched recursively for `.md` files) or a single Markdown file.
    pub path: Option<String>,
}

/// A checkbox task found in a note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteTask {
    pub name: String,
    pub done: bool,
    pub target: Option<u32>,
    /// Due date from the Obsidian Tasks `📅 YYYY-MM-DD` field or Dataview `[due:: YYYY-MM-DD]`.
    pub due: Option<chrono::NaiveDate>,
    pub file: PathBuf,
    /// Zero-based line number, used as a hint when writing the checkbox back.
    pub line: usize,
}

/// What one sync changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub tasks: usize,
    pub files: usize,
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
    /// Tasks whose checkbox text was edited in place: (old name, new name).
    pub renamed: Vec<(String, String)>,
}

impl SyncReport {
    pub fn summary(&self) -> String {
        let mut text = format!(
            "Synced {} task{} from {} note{}",
            self.tasks,
            if self.tasks == 1 { "" } else { "s" },
            self.files,
            if self.files == 1 { "" } else { "s" }
        );
        let changes: Vec<String> = [
            (self.renamed.len(), "renamed"),
            (self.added, "added"),
            (self.updated, "updated"),
            (self.removed, "removed"),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, label)| format!("{count} {label}"))
        .collect();
        if !changes.is_empty() {
            text.push_str(&format!(" ({})", changes.join(", ")));
        }
        text
    }
}

/// Upper bounds on a scan, so a misconfigured path (such as `~`) stays cheap.
const MAX_FILES: usize = 20_000;
const MAX_ENTRIES: usize = 200_000;
/// Background syncs check the folder at most this often.
const BACKGROUND_INTERVAL: std::time::Duration = std::time::Duration::from_secs(3);

pub fn expand(path: &str) -> PathBuf {
    let path = path.trim();
    if path == "~" {
        return dirs::home_dir().unwrap_or_default();
    }
    match path.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
        None => PathBuf::from(path),
    }
}

/// Validates a user-entered notes path and returns its expanded form.
pub fn check_path(path: &str) -> anyhow::Result<PathBuf> {
    let root = expand(path);
    anyhow::ensure!(
        root.exists(),
        "Notes folder not found: {}",
        root.display()
    );
    Ok(root)
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct Checkbox<'a> {
    /// Byte offset of the status character (the space or `x` between the brackets).
    status_offset: usize,
    status: char,
    text: &'a str,
}

/// Recognizes `- [ ] text`, `* [x] text`, `+ [ ] text`, `1. [ ] text` and `1) [ ] text`,
/// with any indentation.
fn checkbox(line: &str) -> Option<Checkbox<'_>> {
    let indent = line.len() - line.trim_start().len();
    let rest = &line[indent..];
    let after_marker = if let Some(rest) = rest
        .strip_prefix("- ")
        .or_else(|| rest.strip_prefix("* "))
        .or_else(|| rest.strip_prefix("+ "))
    {
        rest
    } else {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 || digits > 9 {
            return None;
        }
        let rest = &rest[digits..];
        rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") "))?
    };
    let body = after_marker.trim_start_matches(' ');
    let bytes = body.as_bytes();
    if bytes.len() < 4 || bytes[0] != b'[' || bytes[2] != b']' || bytes[3] != b' ' {
        return None;
    }
    if !bytes[1].is_ascii() {
        return None;
    }
    let text = body[4..].trim();
    if text.is_empty() {
        return None;
    }
    Some(Checkbox {
        status_offset: line.len() - body.len() + 1,
        status: bytes[1] as char,
        text,
    })
}

/// Open and done states. Other Obsidian statuses (`-` cancelled, `>` deferred, ...) are skipped.
fn state(status: char) -> Option<bool> {
    match status {
        ' ' | '/' => Some(false),
        'x' | 'X' => Some(true),
        _ => None,
    }
}

fn is_date(value: &str) -> bool {
    value.len() == 10
        && value
            .bytes()
            .enumerate()
            .all(|(index, byte)| match index {
                4 | 7 => byte == b'-',
                _ => byte.is_ascii_digit(),
            })
}

/// Emoji that start metadata: the Obsidian Tasks plugin's fields plus Pomotui's 🍅 target.
/// Everything from the first one onward is metadata, as the Tasks plugin requires.
const SIGNIFIERS: &[char] = &[
    '📅', '📆', '🗓', '⏳', '🛫', '➕', '✅', '❌', '🏁', '🔁', '⏫', '🔼', '🔽', '🔺', '⏬',
    '🆔', '⛔', '🍅',
];
const DUE: &[char] = &['📅', '📆', '🗓'];
const TOMATO: char = '🍅';

/// What a checkbox's text says: its name and the metadata Pomotui understands.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Parsed {
    name: String,
    target: Option<u32>,
    due: Option<chrono::NaiveDate>,
}

fn parse_date(value: &str) -> Option<chrono::NaiveDate> {
    is_date(value)
        .then(|| chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").ok())
        .flatten()
}

/// Removes a Dataview inline field such as `[due:: 2026-12-01]` and returns its value.
fn take_field(text: &mut String, key: &str) -> Option<String> {
    let opener = format!("[{key}::");
    let start = text.to_ascii_lowercase().find(&opener)?;
    let length = text[start..].find(']')?;
    let value = text[start + opener.len()..start + length].trim().to_string();
    text.replace_range(start..start + length + 1, " ");
    Some(value)
}

/// Byte offset where metadata begins in a checkbox's text, if it has any.
fn metadata_start(text: &str) -> Option<usize> {
    text.char_indices()
        .find(|(_, character)| SIGNIFIERS.contains(character))
        .map(|(index, _)| index)
}

/// The task name and metadata of a checkbox's text. The name excludes every Tasks-plugin
/// field (due, scheduled and done dates, priority, recurrence, ...), the 🍅 target and a
/// trailing block reference, so it stays the same when any of those change.
fn clean(text: &str) -> Parsed {
    let mut text = text.to_string();
    let mut target = take_field(&mut text, "pomodoros").and_then(|value| value.parse().ok());
    let mut due = take_field(&mut text, "due").and_then(|value| parse_date(&value));
    let (description, metadata) = match metadata_start(&text) {
        Some(index) => text.split_at(index),
        None => (text.as_str(), ""),
    };
    let tokens: Vec<&str> = metadata.split_whitespace().collect();
    for (index, token) in tokens.iter().enumerate() {
        let next = tokens.get(index + 1).copied();
        let token = token.trim_end_matches('\u{fe0f}');
        if let Some(rest) = token.strip_prefix(TOMATO) {
            let rest = rest.trim_start_matches('\u{fe0f}');
            let value = if rest.is_empty() { next } else { Some(rest) };
            if let Some(value) = value.and_then(|value| value.parse().ok()) {
                target = Some(value);
            }
        } else if token.chars().count() == 1
            && token.chars().next().is_some_and(|c| DUE.contains(&c))
            && let Some(date) = next.and_then(parse_date)
        {
            due = Some(date);
        }
    }
    let words: Vec<&str> = description.split_whitespace().collect();
    let mut kept = words.clone();
    if let Some(last) = words.last()
        && last.len() > 1
        && last.starts_with('^')
        && last[1..]
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '-')
    {
        kept.pop();
    }
    Parsed {
        name: kept.join(" "),
        target: target.filter(|target| *target > 0),
        due,
    }
}

/// Checkbox tasks in one note, skipping fenced code blocks.
pub fn parse(text: &str, file: &Path) -> Vec<NoteTask> {
    let mut tasks = Vec::new();
    let mut fence: Option<&str> = None;
    for (line_number, raw) in text.split('\n').enumerate() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = line.trim_start();
        let opener = if trimmed.starts_with("```") {
            Some("```")
        } else if trimmed.starts_with("~~~") {
            Some("~~~")
        } else {
            None
        };
        match (fence, opener) {
            (None, Some(marker)) => {
                fence = Some(marker);
                continue;
            }
            (Some(open), Some(marker)) if open == marker => {
                fence = None;
                continue;
            }
            (Some(_), _) => continue,
            _ => {}
        }
        let Some(found) = checkbox(line) else {
            continue;
        };
        let Some(done) = state(found.status) else {
            continue;
        };
        let Parsed { name, target, due } = clean(found.text);
        if name.is_empty() {
            continue;
        }
        tasks.push(NoteTask {
            name,
            done,
            target,
            due,
            file: file.to_path_buf(),
            line: line_number,
        });
    }
    tasks
}

// ---------------------------------------------------------------------------
// Scanning
// ---------------------------------------------------------------------------

fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
}

/// Markdown files under `root` in a stable order. Hidden entries (`.obsidian`, `.trash`, `.git`)
/// and symbolic links are skipped. A single file is returned as-is.
pub fn markdown_files(root: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let metadata = fs::metadata(root)?;
    if metadata.is_file() {
        return Ok(vec![root.to_path_buf()]);
    }
    let mut files = Vec::new();
    let mut visited = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > MAX_ENTRIES {
                files.sort();
                return Ok(files);
            }
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() && is_markdown(&path) {
                files.push(path);
                if files.len() >= MAX_FILES {
                    files.sort();
                    return Ok(files);
                }
            }
        }
    }
    files.sort();
    Ok(files)
}

/// Every checkbox task under `root`. When two notes contain the same task name, the first one
/// (by path, then line) wins, because Pomotui task names are unique.
pub fn scan(root: &Path) -> anyhow::Result<(Vec<NoteTask>, usize)> {
    let files = markdown_files(root)?;
    let mut seen = HashSet::new();
    let mut tasks = Vec::new();
    for file in &files {
        let Ok(text) = fs::read_to_string(file) else {
            continue;
        };
        for task in parse(&text, file) {
            if seen.insert(task.name.to_ascii_lowercase()) {
                tasks.push(task);
            }
        }
    }
    Ok((tasks, files.len()))
}

/// A cheap change detector: file paths, sizes and modification times.
fn fingerprint(root: &Path) -> Option<u64> {
    let files = markdown_files(root).ok()?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    root.hash(&mut hasher);
    for file in files {
        let metadata = fs::metadata(&file).ok()?;
        file.hash(&mut hasher);
        metadata.len().hash(&mut hasher);
        metadata.modified().ok().hash(&mut hasher);
    }
    Some(hasher.finish())
}

static LAST_SYNC: Mutex<Option<u64>> = Mutex::new(None);

/// Syncs notes into the task list. Without `force`, an unchanged folder is skipped, which keeps
/// the once-a-second refresh cheap. Returns `None` when sync is off or nothing changed.
pub fn sync(config: &NotesSyncConfig, force: bool) -> anyhow::Result<Option<SyncReport>> {
    if !config.enabled {
        return Ok(None);
    }
    let Some(path) = config.path.as_deref().filter(|path| !path.trim().is_empty()) else {
        anyhow::bail!("Choose a notes folder first");
    };
    let root = check_path(path)?;
    let stamp = fingerprint(&root);
    if !force
        && stamp.is_some()
        && LAST_SYNC.lock().ok().and_then(|last| *last) == stamp
    {
        return Ok(None);
    }
    let (found, files) = scan(&root)?;
    let mut report = crate::storage::merge_note_tasks(&found)?;
    report.files = files;
    // Fingerprint after the merge so the scan we just applied is the one remembered.
    if let Ok(mut last) = LAST_SYNC.lock() {
        *last = stamp;
    }
    Ok(Some(report))
}

/// Forces the next `sync` call to rescan even when the folder looks unchanged.
pub fn invalidate() {
    if let Ok(mut last) = LAST_SYNC.lock() {
        *last = None;
    }
}

/// Background sync used by task listings: failures are logged rather than surfaced, since the
/// task list must keep working when a notes folder is temporarily unavailable.
pub fn sync_quietly(config: &NotesSyncConfig) -> Option<SyncReport> {
    static LAST_CHECK: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    if !config.enabled {
        return None;
    }
    if let Ok(mut last) = LAST_CHECK.lock() {
        if last.is_some_and(|at| at.elapsed() < BACKGROUND_INTERVAL) {
            return None;
        }
        *last = Some(std::time::Instant::now());
    }
    match sync(config, false) {
        Ok(report) => report,
        Err(error) => {
            tracing::warn!(%error, "notes sync failed");
            None
        }
    }
}

// ---------------------------------------------------------------------------
// Writing back
// ---------------------------------------------------------------------------

/// Finds the checkbox for `name` in a note's text: the recorded line when it still matches,
/// otherwise the first matching line. Returns the line's byte offset and text (without `\r`).
fn locate<'a>(text: &'a str, source: &TaskSource, name: &str) -> anyhow::Result<(usize, &'a str)> {
    let matches = |line: &str| {
        checkbox(line).is_some_and(|found| {
            state(found.status).is_some() && clean(found.text).name.eq_ignore_ascii_case(name)
        })
    };
    let mut lines = Vec::new();
    let mut start = 0;
    for raw in text.split('\n') {
        lines.push((start, raw.strip_suffix('\r').unwrap_or(raw)));
        start += raw.len() + 1;
    }
    let position = lines
        .get(source.line)
        .filter(|(_, line)| matches(line))
        .map(|_| source.line)
        .or_else(|| lines.iter().position(|(_, line)| matches(line)))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "Couldn't find \"{name}\" in {}; it may have been edited",
                source.file.file_name().unwrap_or_default().to_string_lossy()
            )
        })?;
    Ok(lines[position])
}

fn read_note(file: &Path) -> anyhow::Result<String> {
    fs::read_to_string(file)
        .map_err(|error| anyhow::anyhow!("Couldn't open {}: {error}", file.display()))
}

/// Ticks or unticks the checkbox for `name` in its note. Only the status character changes.
pub fn set_checkbox(source: &TaskSource, name: &str, done: bool) -> anyhow::Result<()> {
    let text = read_note(&source.file)?;
    let (line_start, line) = locate(&text, source, name)?;
    let found = checkbox(line).expect("located lines are checkboxes");
    if state(found.status) == Some(done) {
        return Ok(());
    }
    let offset = line_start + found.status_offset;
    let mut updated = text.clone();
    updated.replace_range(offset..offset + 1, if done { "x" } else { " " });
    write_atomically(&source.file, &updated)?;
    invalidate();
    Ok(())
}

/// Removes every 🍅 target (with its number) and `[pomodoros:: N]` field from a checkbox body.
fn without_target(body: &str) -> String {
    let mut body = body.to_string();
    let _ = take_field(&mut body, "pomodoros");
    while let Some(start) = body.find(TOMATO) {
        let mut end = start + TOMATO.len_utf8();
        let rest = &body[end..];
        let rest_trimmed = rest.trim_start_matches('\u{fe0f}').trim_start_matches(' ');
        end += rest.len() - rest_trimmed.len();
        end += rest_trimmed.bytes().take_while(u8::is_ascii_digit).count();
        let start = if body[..start].ends_with(' ') { start - 1 } else { start };
        body.replace_range(start..end, "");
    }
    // Collapse the doubled spaces a removal can leave, without touching other spacing.
    while body.contains("  ") {
        body = body.replace("  ", " ");
    }
    body.trim_end().to_string()
}

/// Sets (or, with `None`, removes) the 🍅 target on the checkbox for `name`. The target goes
/// at the end of the description, before any Tasks-plugin fields, so that plugin still reads
/// its due dates; a trailing block reference stays last.
pub fn set_target(source: &TaskSource, name: &str, target: Option<u32>) -> anyhow::Result<()> {
    let text = read_note(&source.file)?;
    let (line_start, line) = locate(&text, source, name)?;
    let found = checkbox(line).expect("located lines are checkboxes");
    let body_start = found.status_offset + 3;
    let body = without_target(line.get(body_start..).unwrap_or_default());
    let new_body = match target {
        None => body,
        Some(target) => {
            let marker = format!("{TOMATO} {target}");
            let block = body
                .rfind(" ^")
                .filter(|index| {
                    body[index + 2..]
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-')
                        && body.len() > index + 2
                });
            match metadata_start(&body).or(block) {
                Some(index) => format!(
                    "{} {marker} {}",
                    body[..index].trim_end(),
                    body[index..].trim_start()
                ),
                None => format!("{body} {marker}"),
            }
        }
    };
    let mut updated = text.clone();
    updated.replace_range(
        line_start + body_start..line_start + line.len(),
        new_body.trim_start(),
    );
    write_atomically(&source.file, &updated)?;
    invalidate();
    Ok(())
}

/// Adds `- [ ] name` as the last line of a note, keeping its existing line endings.
pub fn append_task(file: &Path, name: &str) -> anyhow::Result<()> {
    let name = name.trim();
    anyhow::ensure!(!name.is_empty(), "task name cannot be empty");
    anyhow::ensure!(
        !name.contains('\n') && !name.contains('\r'),
        "task name must be a single line"
    );
    let mut text = fs::read_to_string(file)
        .map_err(|error| anyhow::anyhow!("Couldn't open {}: {error}", file.display()))?;
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    if !text.is_empty() && !text.ends_with('\n') {
        text.push_str(newline);
    }
    text.push_str(&format!("- [ ] {name}{newline}"));
    write_atomically(file, &text)?;
    invalidate();
    Ok(())
}

fn write_atomically(file: &Path, contents: &str) -> anyhow::Result<()> {
    let directory = file.parent().unwrap_or_else(|| Path::new("."));
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    // A dot-prefixed temporary file is ignored by Obsidian while it exists.
    let temp = directory.join(format!(".{name}.pomotui-{}.tmp", uuid::Uuid::new_v4()));
    let permissions = fs::metadata(file)?.permissions();
    let result = (|| -> anyhow::Result<()> {
        let mut handle = fs::File::create(&temp)?;
        handle.write_all(contents.as_bytes())?;
        handle.sync_all()?;
        fs::set_permissions(&temp, permissions)?;
        fs::rename(&temp, file)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(text: &str) -> Vec<(String, bool, Option<u32>)> {
        parse(text, Path::new("note.md"))
            .into_iter()
            .map(|task| (task.name, task.done, task.target))
            .collect()
    }

    #[test]
    fn parses_common_checkbox_forms() {
        let note = "# Today\n\
            - [ ] Write report\n\
            * [x] Read chapter 4 🍅 3\n\
            + [ ] Refactor parser [pomodoros:: 6]\n\
            \t- [/] Nested in progress\n\
            1. [ ] Numbered\n\
            2) [X] Numbered done\n\
            - [-] Cancelled\n\
            - [ ]\n\
            - plain bullet\n\
            [ ] not a list item\n";
        assert_eq!(
            names(note),
            vec![
                ("Write report".into(), false, None),
                ("Read chapter 4".into(), true, Some(3)),
                ("Refactor parser".into(), false, Some(6)),
                ("Nested in progress".into(), false, None),
                ("Numbered".into(), false, None),
                ("Numbered done".into(), true, None),
            ]
        );
    }

    #[test]
    fn names_stay_stable_when_obsidian_adds_metadata() {
        assert_eq!(clean("Ship it ✅ 2026-11-20").name, "Ship it");
        assert_eq!(clean("Ship it ^a1b2c3").name, "Ship it");
        assert_eq!(clean("Ship  it   🍅5").name, "Ship it");
        assert_eq!(clean("Ship it 🍅5").target, Some(5));
        assert_eq!(clean("Ship it 🍅 0").target, None);
        assert_eq!(clean("Fix ^ caret").name, "Fix ^ caret");
    }

    #[test]
    fn tasks_plugin_fields_are_metadata_not_name() {
        let parsed = clean("Study for toets 🍅 3 ⏫ 🔁 every week 📅 2026-12-01 ⏳ 2026-11-28");
        assert_eq!(parsed.name, "Study for toets");
        assert_eq!(parsed.target, Some(3));
        assert_eq!(parsed.due, chrono::NaiveDate::from_ymd_opt(2026, 12, 1));
        // Moving the deadline keeps the same task.
        assert_eq!(clean("Study for toets 📅 2026-12-08 🍅 3").name, "Study for toets");
        let dataview = clean("Essay [due:: 2026-12-03] [pomodoros:: 5]");
        assert_eq!(dataview.name, "Essay");
        assert_eq!(dataview.target, Some(5));
        assert_eq!(dataview.due, chrono::NaiveDate::from_ymd_opt(2026, 12, 3));
        assert_eq!(clean("Leren 📅\u{fe0f} 2026-12-02").due, chrono::NaiveDate::from_ymd_opt(2026, 12, 2));
        assert_eq!(clean("Bad date 📅 2026-13-40").due, None);
    }

    #[test]
    fn targets_are_written_before_tasks_plugin_fields() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("SK.md");
        let original = "- [ ] Groepen leren 🍅 2\n- [ ] Toets ⏫ 📅 2026-12-01 ^blk1\n- [x] Plain\n";
        fs::write(&file, original).unwrap();
        let source = |line| TaskSource {
            file: file.clone(),
            line,
        };
        set_target(&source(0), "Groepen leren", Some(5)).unwrap();
        set_target(&source(1), "Toets", Some(3)).unwrap();
        set_target(&source(2), "Plain", Some(1)).unwrap();
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "- [ ] Groepen leren 🍅 5\n- [ ] Toets 🍅 3 ⏫ 📅 2026-12-01 ^blk1\n- [x] Plain 🍅 1\n"
        );
        set_target(&source(0), "Groepen leren", None).unwrap();
        assert!(fs::read_to_string(&file).unwrap().starts_with("- [ ] Groepen leren\n"));
        let names: Vec<_> = parse(&fs::read_to_string(&file).unwrap(), &file)
            .into_iter()
            .map(|task| (task.name, task.target))
            .collect();
        assert_eq!(names[1], ("Toets".to_string(), Some(3)));
    }

    #[test]
    fn code_blocks_are_ignored() {
        let note = "- [ ] Real\n```\n- [ ] In code\n```\n~~~md\n- [ ] Also code\n~~~\n- [x] After\n";
        assert_eq!(
            names(note),
            vec![("Real".into(), false, None), ("After".into(), true, None)]
        );
    }

    #[test]
    fn writing_back_changes_only_the_status_character() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Work.md");
        let original = "Intro\r\n  - [ ] Write report 🍅 2\r\n- [x] Done thing\r\nTrailing";
        fs::write(&file, original).unwrap();
        let source = TaskSource {
            file: file.clone(),
            line: 1,
        };
        set_checkbox(&source, "write report", true).unwrap();
        let ticked = fs::read_to_string(&file).unwrap();
        assert_eq!(ticked, original.replace("- [ ] Write", "- [x] Write"));
        assert_eq!(ticked.len(), original.len());

        // A stale line hint still finds the task by name.
        let moved = TaskSource {
            file: file.clone(),
            line: 0,
        };
        set_checkbox(&moved, "Done thing", false).unwrap();
        assert!(fs::read_to_string(&file).unwrap().contains("- [ ] Done thing"));

        let missing = set_checkbox(&source, "Nope", true).unwrap_err();
        assert!(missing.to_string().contains("Couldn't find"));
        let leftovers = fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(leftovers, 1, "no temporary files are left behind");
    }

    #[test]
    fn appended_tasks_become_the_last_line() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Math.md");
        fs::write(&file, "# Math\r\n- [ ] Problem set 4").unwrap();
        append_task(&file, " Problem set 5 ").unwrap();
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "# Math\r\n- [ ] Problem set 4\r\n- [ ] Problem set 5\r\n"
        );
        let empty = dir.path().join("Chemistry.md");
        fs::write(&empty, "").unwrap();
        append_task(&empty, "Lab report").unwrap();
        assert_eq!(fs::read_to_string(&empty).unwrap(), "- [ ] Lab report\n");
        assert!(append_task(&empty, "two\nlines").is_err());
        let names: Vec<_> = parse(&fs::read_to_string(&file).unwrap(), &file)
            .into_iter()
            .map(|task| task.name)
            .collect();
        assert_eq!(names, vec!["Problem set 4", "Problem set 5"]);
    }

    #[test]
    fn scanning_skips_hidden_folders_and_dedupes_names() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".obsidian")).unwrap();
        fs::create_dir_all(dir.path().join("Projects")).unwrap();
        fs::write(dir.path().join(".obsidian/x.md"), "- [ ] Hidden\n").unwrap();
        fs::write(dir.path().join("A.md"), "- [ ] Shared\n- [ ] Alpha\n").unwrap();
        fs::write(dir.path().join("Projects/B.md"), "- [x] shared\n- [ ] Beta\n").unwrap();
        fs::write(dir.path().join("notes.txt"), "- [ ] Not markdown\n").unwrap();
        let (tasks, files) = scan(dir.path()).unwrap();
        assert_eq!(files, 2);
        let found: Vec<_> = tasks.iter().map(|task| task.name.as_str()).collect();
        assert_eq!(found, vec!["Shared", "Alpha", "Beta"]);
        assert!(!tasks[0].done, "the first occurrence wins");

        let (single, files) = scan(&dir.path().join("A.md")).unwrap();
        assert_eq!((single.len(), files), (2, 1));
    }

    #[test]
    fn summaries_read_naturally() {
        let report = SyncReport {
            tasks: 1,
            files: 1,
            added: 1,
            ..SyncReport::default()
        };
        assert_eq!(report.summary(), "Synced 1 task from 1 note (1 added)");
        assert_eq!(
            SyncReport {
                tasks: 4,
                files: 2,
                ..SyncReport::default()
            }
            .summary(),
            "Synced 4 tasks from 2 notes"
        );
    }
}
