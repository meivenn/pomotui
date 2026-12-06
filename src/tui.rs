//! Ratatui rendering for Pomotui.
//!
//! The renderer is deliberately read-only: every countdown value comes from the authoritative
//! `Status` snapshot produced by the core engine. Drawing never advances the timer. The only
//! input-related output is `HitAreas`, which lets the event loop translate mouse clicks on
//! navigation items and list rows without coupling the renderer to keyboard handling.
//!
//! Visual language
//! ---------------
//! Every screen shares one frame: a header with the brand, clickable section tabs and the
//! connection/clock status, a body built from rounded cards, and a footer of key chips. Colors
//! are derived from the seven theme colors (surface, selection, hairline, muted and faint
//! tones are blended from them), so every built-in and custom palette gets the same depth.
//! ASCII icon mode switches every glyph, including borders, to printable ASCII.

use crate::Screen;
use chrono::{DateTime, Local, NaiveDate};
use pomotui::analytics;
use pomotui::core::{SessionKind, SessionOutcome, SessionRecord, Status};
use pomotui::icons::{IconMode, Icons};
use pomotui::storage::{AppConfig, Task};
use pomotui::themes::Theme;
use ratatui::{
    Frame,
    buffer::Buffer,
    layout::{Alignment, Constraint, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    symbols::border,
    text::{Line, Span, Text},
    widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph},
};
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// A clickable region from the most recent frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    Nav(Screen),
    Row(usize),
    /// A session button in the timer's session switcher.
    Session(SessionKind),
    /// The countdown digits; clicking them starts or pauses the timer.
    Timer,
    /// A row of the subject sidebar: 0 is "All", then `View::subjects` in order.
    Folder(usize),
}

/// A subject folder on the Tasks screen: one note in the notes folder, or "Other" for tasks
/// created in Pomotui.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    pub name: String,
    /// The note new tasks in this subject are written to.
    pub file: Option<std::path::PathBuf>,
    pub open: usize,
    pub total: usize,
}

/// Subjects from every note in the notes folder (so an empty note can receive its first task)
/// and from the tasks themselves, alphabetically, with tasks created in Pomotui last. Without any
/// note there are no subjects, and the Tasks screen keeps its plain list.
pub fn subjects(tasks: &[Task], note_files: &[std::path::PathBuf]) -> Vec<Subject> {
    if note_files.is_empty() && tasks.iter().all(|task| task.source.is_none()) {
        return Vec::new();
    }
    let mut list: Vec<Subject> = Vec::new();
    let entry = |list: &mut Vec<Subject>, name: String, file: Option<std::path::PathBuf>| {
        let index = match list
            .iter()
            .position(|subject| subject.name.eq_ignore_ascii_case(&name))
        {
            Some(index) => index,
            None => {
                list.push(Subject {
                    name,
                    file: None,
                    open: 0,
                    total: 0,
                });
                list.len() - 1
            }
        };
        if list[index].file.is_none() {
            list[index].file = file;
        }
        index
    };
    for file in note_files {
        if let Some(stem) = file.file_stem() {
            entry(&mut list, stem.to_string_lossy().into_owned(), Some(file.clone()));
        }
    }
    for task in tasks {
        let file = task.source.as_ref().map(|source| source.file.clone());
        let index = entry(&mut list, task.subject(), file);
        list[index].total += 1;
        if !task.completed {
            list[index].open += 1;
        }
    }
    list.sort_by(|a, b| {
        (a.file.is_none(), a.name.to_lowercase()).cmp(&(b.file.is_none(), b.name.to_lowercase()))
    });
    list
}

#[derive(Debug, Clone, Default)]
pub struct HitAreas {
    targets: Vec<(HitTarget, Rect)>,
    scroll_limit: Option<u16>,
}

impl HitAreas {
    fn add(&mut self, target: HitTarget, rect: Rect) {
        if rect.width > 0 && rect.height > 0 {
            self.targets.push((target, rect));
        }
    }

    /// The largest useful scroll offset of the last frame's scrollable text, if it had one.
    pub fn scroll_limit(&self) -> Option<u16> {
        self.scroll_limit
    }

    pub fn hit(&self, column: u16, row: u16) -> Option<HitTarget> {
        self.targets.iter().rev().find_map(|(target, rect)| {
            if column >= rect.x
                && column < rect.x.saturating_add(rect.width)
                && row >= rect.y
                && row < rect.y.saturating_add(rect.height)
            {
                Some(*target)
            } else {
                None
            }
        })
    }
}

/// The tone of a status-line notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Success,
    Warning,
    Error,
}

pub struct View<'a> {
    pub status: &'a Status,
    pub compact: bool,
    pub zen: bool,
    pub remote: bool,
    pub theme: Theme,
    pub icon_mode: IconMode,
    pub icons: Icons,
    pub config: &'a AppConfig,
    pub screen: Screen,
    /// Tasks shown on the Tasks screen, after the subject, text filter and sort.
    pub tasks: &'a [Task],
    /// Every task, for subject counts and lookups.
    pub all_tasks: &'a [Task],
    pub subjects: &'a [Subject],
    /// The selected subject folder; `None` is "All".
    pub task_folder: Option<&'a str>,
    pub history: &'a [SessionRecord],
    pub visible_history: &'a [SessionRecord],
    pub selected: usize,
    pub connection_error: Option<&'a str>,
    pub completion_flash: bool,
    pub history_detail: bool,
    pub task_filter: &'a str,
    pub task_sort: u8,
    pub animation_phase: u8,
    pub now: DateTime<Local>,
    pub scroll: u16,
    pub history_date: Option<NaiveDate>,
    pub history_session: Option<SessionKind>,
    pub history_task: Option<&'a str>,
    /// The running daemon is an older build that does not understand this client's data.
    pub daemon_outdated: bool,
    /// A transient message that replaces the footer hints while it is visible.
    pub notice: Option<(&'a str, NoticeKind)>,
}

pub fn draw(f: &mut Frame, v: &View) -> HitAreas {
    let area = f.area();
    let c = Ctx::new(v);
    f.render_widget(Block::default().style(c.base()), area);
    if area.width == 0 || area.height == 0 {
        return HitAreas::default();
    }
    if v.status.recovered {
        c.recovery(f, area);
        return HitAreas::default();
    }
    match v.screen {
        Screen::Dashboard if v.compact => {
            let mut hits = HitAreas::default();
            c.compact(f, area, &mut hits);
            hits
        }
        Screen::Dashboard if v.zen => {
            let mut hits = HitAreas::default();
            c.zen(f, area, &mut hits);
            hits
        }
        Screen::Dashboard => c.dashboard(f, area),
        Screen::Tasks => c.tasks(f, area),
        Screen::History => c.history(f, area),
        Screen::Statistics => c.statistics(f, area),
        Screen::Settings => c.settings(f, area),
        Screen::Help => c.help(f, area),
    }
}

// ---------------------------------------------------------------------------
// Palette and glyphs
// ---------------------------------------------------------------------------

/// The theme's seven colors plus tones blended from them.
#[derive(Debug, Clone, Copy)]
struct Pal {
    bg: Color,
    fg: Color,
    accent: Color,
    border: Color,
    success: Color,
    warning: Color,
    error: Color,
    /// Slightly lifted background used behind key chips and input fields.
    surface: Color,
    /// Accent-tinted background of the selected row.
    select: Color,
    /// Hairline color for card borders and rules.
    line: Color,
    /// Secondary text.
    muted: Color,
    /// Tertiary text, empty bar tracks and placeholders.
    faint: Color,
}

impl Pal {
    fn new(theme: &Theme) -> Self {
        let blend = |a, b, t, fallback| mix(a, b, t).unwrap_or(fallback);
        Self {
            bg: theme.background,
            fg: theme.foreground,
            accent: theme.accent,
            border: theme.border,
            success: theme.success,
            warning: theme.warning,
            error: theme.error,
            surface: blend(theme.background, theme.foreground, 0.08, theme.border),
            select: blend(theme.background, theme.accent, 0.20, theme.border),
            line: blend(theme.border, theme.background, 0.25, theme.border),
            muted: blend(theme.foreground, theme.background, 0.40, theme.border),
            faint: blend(theme.foreground, theme.background, 0.70, theme.border),
        }
    }

    /// A quieter version of `color`, used for paused digits and secondary bars.
    fn soft(&self, color: Color) -> Color {
        mix(color, self.bg, 0.45).unwrap_or(self.border)
    }
}

fn mix(a: Color, b: Color, t: f32) -> Option<Color> {
    match (a, b) {
        (Color::Rgb(r1, g1, b1), Color::Rgb(r2, g2, b2)) => {
            let lerp = |x: u8, y: u8| {
                (f32::from(x) + (f32::from(y) - f32::from(x)) * t)
                    .round()
                    .clamp(0.0, 255.0) as u8
            };
            Some(Color::Rgb(lerp(r1, r2), lerp(g1, g2), lerp(b1, b2)))
        }
        _ => None,
    }
}

struct Glyphs {
    rule: &'static str,
    bar: &'static str,
    bar_half: &'static str,
    track: &'static str,
    select: &'static str,
    sep: &'static str,
    ellipsis: &'static str,
    chevron_left: &'static str,
    chevron_right: &'static str,
    swatch: &'static str,
    underline: &'static str,
    arrow: &'static str,
    pixel: char,
    columns: [char; 9],
    spark: [char; 9],
    baseline: char,
}

static FANCY: Glyphs = Glyphs {
    rule: "─",
    bar: "━",
    bar_half: "╸",
    track: "━",
    select: "▌",
    sep: "·",
    ellipsis: "…",
    chevron_left: "‹",
    chevron_right: "›",
    swatch: "■",
    underline: "━",
    arrow: "→",
    pixel: '█',
    columns: [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'],
    spark: [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'],
    baseline: '▁',
};

static PLAIN: Glyphs = Glyphs {
    rule: "-",
    bar: "=",
    bar_half: "-",
    track: "-",
    select: ">",
    sep: "|",
    ellipsis: "...",
    chevron_left: "<",
    chevron_right: ">",
    swatch: "#",
    underline: "=",
    arrow: "->",
    pixel: '#',
    columns: [' ', '.', '.', ':', ':', '|', '|', '#', '#'],
    spark: [' ', '.', ':', '-', '=', '+', '*', '#', '@'],
    baseline: '_',
};

const ASCII_BORDER: border::Set = border::Set {
    top_left: "+",
    top_right: "+",
    bottom_left: "+",
    bottom_right: "+",
    vertical_left: "|",
    vertical_right: "|",
    horizontal_top: "-",
    horizontal_bottom: "-",
};

fn glyphs(ascii: bool) -> &'static Glyphs {
    if ascii { &PLAIN } else { &FANCY }
}

// ---------------------------------------------------------------------------
// Text measurement
// ---------------------------------------------------------------------------

fn tw(value: &str) -> usize {
    Span::raw(value).width()
}

fn spans_w(spans: &[Span]) -> usize {
    spans.iter().map(Span::width).sum()
}

fn char_w(character: char) -> usize {
    let mut bytes = [0u8; 4];
    tw(character.encode_utf8(&mut bytes))
}

/// Shortens `value` to at most `max` columns, ending in `ellipsis` when cut.
fn fit_with(value: &str, max: usize, ellipsis: &str) -> String {
    if tw(value) <= max {
        return value.to_string();
    }
    let ellipsis_w = tw(ellipsis);
    let budget = max.saturating_sub(ellipsis_w);
    let mut out = String::new();
    let mut used = 0;
    for character in value.chars() {
        let width = char_w(character);
        if used + width > budget {
            break;
        }
        out.push(character);
        used += width;
    }
    if max >= ellipsis_w {
        out.push_str(ellipsis);
    }
    out
}

fn pad_with(value: &str, width: usize, ellipsis: &str) -> String {
    let fitted = fit_with(value, width, ellipsis);
    let used = tw(&fitted);
    format!("{fitted}{}", " ".repeat(width.saturating_sub(used)))
}

/// Greedy word wrap by display width; overlong words are split.
fn wrap(value: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut current_w = 0;
    for word in value.split_whitespace() {
        let word_w = tw(word);
        if current_w > 0 && current_w + 1 + word_w <= width {
            current.push(' ');
            current.push_str(word);
            current_w += 1 + word_w;
            continue;
        }
        if current_w > 0 {
            lines.push(std::mem::take(&mut current));
            current_w = 0;
        }
        if word_w <= width {
            current.push_str(word);
            current_w = word_w;
        } else {
            for character in word.chars() {
                let cw = char_w(character);
                if current_w + cw > width && current_w > 0 {
                    lines.push(std::mem::take(&mut current));
                    current_w = 0;
                }
                current.push(character);
                current_w += cw;
            }
        }
    }
    if current_w > 0 || lines.is_empty() {
        lines.push(current);
    }
    lines
}

fn row_at(area: Rect, offset: u16) -> Rect {
    if offset >= area.height {
        Rect::new(area.x, area.y, area.width, 0)
    } else {
        Rect::new(area.x, area.y + offset, area.width, 1)
    }
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width.saturating_sub(2)).max(1).min(area.width);
    let height = height.min(area.height.saturating_sub(2)).max(1).min(area.height);
    Rect::new(
        area.x + area.width.saturating_sub(width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    )
}

fn center_width(area: Rect, width: u16) -> Rect {
    let width = width.min(area.width);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y,
        width,
        area.height,
    )
}

// ---------------------------------------------------------------------------
// Formatting helpers
// ---------------------------------------------------------------------------

fn format_time(seconds: u64) -> String {
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            (seconds % 3600) / 60,
            seconds % 60
        )
    } else {
        format!("{:02}:{:02}", seconds / 60, seconds % 60)
    }
}

fn format_short(seconds: u64) -> String {
    if seconds >= 3600 {
        format!("{}h {:02}m", seconds / 3600, (seconds % 3600) / 60)
    } else {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    }
}

fn format_duration(seconds: u64) -> String {
    if seconds >= 60 {
        format!("{}m", seconds / 60)
    } else {
        format!("{seconds}s")
    }
}

/// Focus totals: `45m`, `3h 05m`.
fn format_focus(seconds: u64) -> String {
    let minutes = seconds / 60;
    if minutes >= 60 {
        format!("{}h {:02}m", minutes / 60, minutes % 60)
    } else {
        format!("{minutes}m")
    }
}

fn percent(remaining: u64, duration: u64) -> f64 {
    if duration == 0 {
        0.0
    } else {
        (1.0 - remaining.min(duration) as f64 / duration as f64).clamp(0.0, 1.0)
    }
}

fn ratio_u64(value: u64, goal: u64) -> f64 {
    if goal == 0 {
        0.0
    } else {
        (value as f64 / goal as f64).clamp(0.0, 1.0)
    }
}

/// Kept for `setting_value`, whose exact output is part of the settings contract.
fn truncate(value: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if value.chars().count() <= width {
        return value.to_string();
    }
    let mut result: String = value.chars().take(width.saturating_sub(3)).collect();
    result.push_str("...");
    result
}

fn session_key(session: SessionKind) -> &'static str {
    match session {
        SessionKind::Work => "work",
        SessionKind::ShortBreak => "short-break",
        SessionKind::LongBreak => "long-break",
    }
}

fn task_stats(history: &[SessionRecord], name: &str) -> (u32, u64) {
    history
        .iter()
        .filter(|record| {
            record.session == SessionKind::Work
                && record.outcome == SessionOutcome::Completed
                && record
                    .task
                    .as_deref()
                    .is_some_and(|task| task.eq_ignore_ascii_case(name))
        })
        .fold((0, 0), |(count, focus), record| {
            (count + 1, focus + record.actual_duration_seconds)
        })
}

fn task_breakdown(history: &[SessionRecord]) -> Vec<(String, u32, u64)> {
    let mut totals: HashMap<String, (u32, u64)> = HashMap::new();
    for record in history.iter().filter(|record| {
        record.session == SessionKind::Work && record.outcome == SessionOutcome::Completed
    }) {
        if let Some(task) = &record.task {
            let entry = totals.entry(task.clone()).or_default();
            entry.0 += 1;
            entry.1 += record.actual_duration_seconds;
        }
    }
    let mut values: Vec<_> = totals
        .into_iter()
        .map(|(name, (count, focus))| (name, count, focus))
        .collect();
    values.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    values
}

fn outcome_label(outcome: SessionOutcome) -> &'static str {
    match outcome {
        SessionOutcome::Completed => "completed",
        SessionOutcome::Skipped => "skipped",
        SessionOutcome::Interrupted => "interrupted",
        SessionOutcome::Abandoned => "abandoned",
    }
}

fn sort_label(sort: u8) -> &'static str {
    match sort {
        1 => "name",
        2 => "progress",
        3 => "due",
        _ => "created",
    }
}

fn extra(v: &View, action: &str, default: &str) -> String {
    v.config
        .keybindings
        .extra
        .get(action)
        .cloned()
        .unwrap_or_else(|| default.to_string())
}

fn hint(key: impl Into<String>, label: &str) -> (String, String) {
    (key.into(), label.to_string())
}

const TABS: [(Screen, &str); 6] = [
    (Screen::Dashboard, "Timer"),
    (Screen::Tasks, "Tasks"),
    (Screen::History, "History"),
    (Screen::Statistics, "Stats"),
    (Screen::Settings, "Settings"),
    (Screen::Help, "Help"),
];

fn screen_label(screen: Screen) -> &'static str {
    TABS.iter()
        .find(|(candidate, _)| *candidate == screen)
        .map(|(_, label)| *label)
        .unwrap_or("Timer")
}

/// Distinct colors for subjects, built from the theme so every palette stays coherent.
fn subject_palette(p: &Pal) -> Vec<Color> {
    let mut colors = vec![p.accent, p.success, p.warning, p.error];
    for (a, b) in [
        (p.accent, p.success),
        (p.error, p.accent),
        (p.success, p.warning),
        (p.warning, p.error),
    ] {
        if let Some(color) = mix(a, b, 0.5) {
            colors.push(color);
        }
    }
    colors
}

/// A subject's color: its position among the note subjects (alphabetical), so each subject
/// keeps a distinct color. Tasks created in Pomotui ("Other") stay neutral.
fn subject_color_in(p: &Pal, note_subjects: &[&str], name: &str) -> Color {
    let palette = subject_palette(p);
    note_subjects
        .iter()
        .position(|subject| subject.eq_ignore_ascii_case(name))
        .map_or(p.muted, |index| palette[index % palette.len()])
}

/// How a due date reads relative to today, and its urgency color.
fn due_label(p: &Pal, due: NaiveDate, today: NaiveDate, done: bool) -> (String, Color) {
    let days = (due - today).num_days();
    let text = match days {
        ..=-1 => format!("{}d late", -days),
        0 => "today".to_string(),
        1 => "tomorrow".to_string(),
        2..=6 => due.format("%a %-d").to_string(),
        _ => due.format("%-d %b").to_string(),
    };
    let color = if done {
        p.faint
    } else {
        match days {
            ..=-1 => p.error,
            0 | 1 => p.warning,
            2..=6 => p.fg,
            _ => p.muted,
        }
    };
    (text, color)
}

// ---------------------------------------------------------------------------
// Big digits
// ---------------------------------------------------------------------------

/// A 3x5 pixel font. Pixels are drawn two columns wide (or 4x2 for the extra-large size), so
/// they appear square in a typical terminal cell grid.
const FONT: [[&str; 5]; 10] = [
    ["###", "# #", "# #", "# #", "###"],
    [" # ", "## ", " # ", " # ", "###"],
    ["###", "  #", "###", "#  ", "###"],
    ["###", "  #", " ##", "  #", "###"],
    ["# #", "# #", "###", "  #", "  #"],
    ["###", "#  ", "###", "  #", "###"],
    ["###", "#  ", "###", "# #", "###"],
    ["###", "  #", "  #", "  #", "  #"],
    ["###", "# #", "###", "# #", "###"],
    ["###", "# #", "###", "  #", "###"],
];
const COLON: [&str; 5] = [" ", "#", " ", "#", " "];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Digits {
    Xl,
    Large,
    Text,
}

impl Digits {
    /// (pixel width, pixel height, gap between glyphs)
    fn metrics(self) -> (usize, usize, usize) {
        match self {
            Digits::Xl => (4, 2, 3),
            Digits::Large => (2, 1, 2),
            Digits::Text => (1, 1, 0),
        }
    }

    fn rows(self) -> u16 {
        match self {
            Digits::Xl => 10,
            Digits::Large => 5,
            Digits::Text => 1,
        }
    }
}

fn glyph_rows(character: char) -> Option<&'static [&'static str; 5]> {
    match character {
        '0'..='9' => Some(&FONT[(character as u8 - b'0') as usize]),
        ':' => Some(&COLON),
        _ => None,
    }
}

fn big_width(time: &str, size: Digits) -> usize {
    if size == Digits::Text {
        return tw(time);
    }
    let (pixel_w, _, gap) = size.metrics();
    let glyphs: usize = time
        .chars()
        .map(|character| glyph_rows(character).map_or(1, |rows| rows[0].len()) * pixel_w)
        .sum();
    glyphs + gap * time.chars().count().saturating_sub(1)
}

fn big_lines(time: &str, size: Digits, pixel: char) -> Vec<String> {
    let (pixel_w, pixel_h, gap) = size.metrics();
    let mut lines = Vec::new();
    for row in 0..5 {
        let mut line = String::new();
        for (index, character) in time.chars().enumerate() {
            if index > 0 {
                line.push_str(&" ".repeat(gap));
            }
            let pattern = glyph_rows(character).map_or(" ", |rows| rows[row]);
            for cell in pattern.chars() {
                let fill = if cell == '#' { pixel } else { ' ' };
                for _ in 0..pixel_w {
                    line.push(fill);
                }
            }
        }
        for _ in 0..pixel_h {
            lines.push(line.clone());
        }
    }
    lines
}

// ---------------------------------------------------------------------------
// Timer stack layout
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct StackOpts {
    /// Session switcher (or, in zen, the letter-spaced session label).
    head: bool,
    cycle: bool,
    controls: bool,
    xl: bool,
    zen: bool,
    /// The session name is already visible elsewhere (e.g. a card title).
    label_shown: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    Head,
    Digits,
    State,
    Progress,
    Cycle,
    Task,
    Gap,
}

#[derive(Debug, Clone, Copy)]
struct Plan {
    digits: Digits,
    gaps: bool,
    head: bool,
    state: bool,
    progress: bool,
    cycle: bool,
    task: bool,
    controls: bool,
}

impl Plan {
    fn full(digits: Digits, opts: &StackOpts) -> Self {
        Self {
            digits,
            gaps: true,
            head: opts.head,
            state: true,
            progress: true,
            cycle: opts.cycle,
            task: true,
            controls: opts.controls,
        }
    }

    fn slots(&self) -> Vec<Slot> {
        let mut slots = Vec::new();
        if self.head {
            slots.push(Slot::Head);
            if self.gaps {
                slots.push(Slot::Gap);
            }
        }
        slots.push(Slot::Digits);
        if (self.state || self.progress) && self.gaps {
            slots.push(Slot::Gap);
        }
        if self.state {
            slots.push(Slot::State);
        }
        if self.progress {
            if self.gaps && self.state {
                slots.push(Slot::Gap);
            }
            slots.push(Slot::Progress);
        }
        if self.cycle || self.task {
            if self.gaps {
                slots.push(Slot::Gap);
            }
            if self.cycle {
                slots.push(Slot::Cycle);
            }
            if self.task {
                slots.push(Slot::Task);
            }
        }
        slots
    }

    fn slot_height(&self, slot: Slot) -> u16 {
        if slot == Slot::Digits {
            self.digits.rows()
        } else {
            1
        }
    }

    fn stack_height(&self) -> u16 {
        self.slots().iter().map(|slot| self.slot_height(*slot)).sum()
    }

    fn controls_height(&self) -> u16 {
        if self.controls {
            1 + u16::from(self.gaps)
        } else {
            0
        }
    }

    fn height(&self) -> u16 {
        self.stack_height() + self.controls_height()
    }

    /// Removes the least important remaining element. Returns false when nothing is left.
    fn degrade(&mut self, deep: bool) -> bool {
        let steps: [&mut bool; 4] = [
            &mut self.gaps,
            &mut self.head,
            &mut self.cycle,
            &mut self.controls,
        ];
        for step in steps {
            if *step {
                *step = false;
                return true;
            }
        }
        if deep {
            for step in [&mut self.task, &mut self.state, &mut self.progress] {
                if *step {
                    *step = false;
                    return true;
                }
            }
        }
        false
    }
}

// ---------------------------------------------------------------------------
// Rendering context
// ---------------------------------------------------------------------------

struct Ctx<'a> {
    v: &'a View<'a>,
    p: Pal,
    g: &'static Glyphs,
    ascii: bool,
}

impl<'a> Ctx<'a> {
    fn new(v: &'a View<'a>) -> Self {
        let ascii = v.icon_mode == IconMode::Ascii;
        Self {
            v,
            p: Pal::new(&v.theme),
            g: glyphs(ascii),
            ascii,
        }
    }

    // -- styles ------------------------------------------------------------

    fn base(&self) -> Style {
        Style::default().fg(self.p.fg).bg(self.p.bg)
    }

    fn s(&self, color: Color) -> Style {
        Style::default().fg(color)
    }

    fn b(&self, color: Color) -> Style {
        Style::default().fg(color).add_modifier(Modifier::BOLD)
    }

    fn fit(&self, value: &str, max: usize) -> String {
        fit_with(value, max, self.g.ellipsis)
    }

    fn pad(&self, value: &str, width: usize) -> String {
        pad_with(value, width, self.g.ellipsis)
    }

    fn session_color(&self, session: SessionKind) -> Color {
        match session {
            SessionKind::Work => self.p.accent,
            SessionKind::ShortBreak => self.p.success,
            SessionKind::LongBreak => self.p.warning,
        }
    }

    fn session_icon(&self, session: SessionKind) -> &'static str {
        match session {
            SessionKind::Work => self.v.icons.work,
            SessionKind::ShortBreak => self.v.icons.short_break,
            SessionKind::LongBreak => self.v.icons.long_break,
        }
    }

    fn screen_icon(&self, screen: Screen) -> &'static str {
        let icons = &self.v.icons;
        match screen {
            Screen::Dashboard => icons.timer,
            Screen::Tasks => icons.tasks,
            Screen::History => icons.history,
            Screen::Statistics => icons.statistics,
            Screen::Settings => icons.settings,
            Screen::Help => icons.help,
        }
    }

    /// The subject of the task named `name`, when it belongs to a note.
    fn note_subject(&self, name: &str) -> Option<String> {
        self.v
            .all_tasks
            .iter()
            .find(|task| task.name.eq_ignore_ascii_case(name))
            .filter(|task| task.source.is_some())
            .map(Task::subject)
    }

    fn note_subject_names(&self) -> Vec<&str> {
        self.v
            .subjects
            .iter()
            .filter(|subject| subject.file.is_some())
            .map(|subject| subject.name.as_str())
            .collect()
    }

    fn subject_color(&self, name: &str) -> Color {
        subject_color_in(&self.p, &self.note_subject_names(), name)
    }

    fn today(&self) -> NaiveDate {
        self.v.now.date_naive()
    }

    fn has_note_subjects(&self) -> bool {
        self.v.subjects.iter().any(|subject| subject.file.is_some())
    }

    fn outcome_color(&self, outcome: SessionOutcome) -> Color {
        match outcome {
            SessionOutcome::Completed => self.p.success,
            SessionOutcome::Skipped => self.p.warning,
            SessionOutcome::Interrupted | SessionOutcome::Abandoned => self.p.error,
        }
    }

    /// Displays a key binding with arrows where the font allows it.
    fn key(&self, key: &str) -> String {
        if self.ascii {
            return key.to_string();
        }
        let pretty = match key.to_ascii_lowercase().as_str() {
            "up" => "↑",
            "down" => "↓",
            "left" => "←",
            "right" => "→",
            "up/down" => "↑↓",
            "left/right" => "←→",
            "backtab" => "⇧tab",
            _ => return key.to_string(),
        };
        pretty.to_string()
    }

    fn chip(&self, key: &str, label: &str) -> Vec<Span<'static>> {
        vec![
            Span::styled(
                format!(" {} ", self.key(key)),
                Style::default()
                    .fg(self.p.accent)
                    .bg(self.p.surface)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" {label}"), self.s(self.p.muted)),
        ]
    }

    fn chip_width(&self, key: &str, label: &str) -> usize {
        tw(&self.key(key)) + 3 + tw(label)
    }

    /// Key chips that fit in `width`, in order.
    fn chips(&self, hints: &[(String, String)], width: usize) -> Line<'static> {
        let mut spans = Vec::new();
        let mut used = 0;
        for (key, label) in hints {
            let add = self.chip_width(key, label) + if spans.is_empty() { 0 } else { 3 };
            if used + add > width {
                break;
            }
            if !spans.is_empty() {
                spans.push(Span::raw("   "));
            }
            spans.extend(self.chip(key, label));
            used += add;
        }
        Line::from(spans)
    }

    fn progress_spans(&self, ratio: f64, width: u16, color: Color) -> Vec<Span<'static>> {
        let width = width.max(1) as usize;
        let ratio = ratio.clamp(0.0, 1.0);
        let (full, half) = if self.ascii {
            ((ratio * width as f64).round() as usize, 0)
        } else {
            let halves = (ratio * width as f64 * 2.0).round() as usize;
            (halves / 2, halves % 2)
        };
        let full = full.min(width);
        let half = half.min(width - full);
        let mut spans = Vec::new();
        if full > 0 {
            spans.push(Span::styled(self.g.bar.repeat(full), self.s(color)));
        }
        if half > 0 {
            spans.push(Span::styled(self.g.bar_half.to_string(), self.s(color)));
        }
        let rest = width - full - half;
        if rest > 0 {
            spans.push(Span::styled(self.g.track.repeat(rest), self.s(self.p.faint)));
        }
        spans
    }

    fn rule(&self, width: u16) -> Line<'static> {
        Line::from(Span::styled(
            self.g.rule.repeat(width as usize),
            self.s(self.p.line),
        ))
    }

    fn kv(&self, key: &str, value: Vec<Span<'static>>, key_w: usize) -> Line<'static> {
        let mut spans = vec![Span::styled(self.pad(key, key_w), self.s(self.p.muted))];
        spans.extend(value);
        Line::from(spans)
    }

    // -- cards ---------------------------------------------------------------

    fn block(&self, border_color: Color) -> Block<'static> {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(self.s(border_color))
            .style(self.base())
            .padding(Padding::horizontal(1));
        if self.ascii {
            block.border_set(ASCII_BORDER)
        } else {
            block.border_type(BorderType::Rounded)
        }
    }

    fn title(
        &self,
        icon: Option<&str>,
        title: &str,
        meta: Option<String>,
        tone: Option<Color>,
    ) -> Line<'static> {
        let mut spans = vec![Span::raw(" ")];
        if let Some(icon) = icon {
            spans.push(Span::styled(
                format!("{icon} "),
                self.s(tone.unwrap_or(self.p.accent)),
            ));
        }
        spans.push(Span::styled(
            title.to_string(),
            self.b(tone.unwrap_or(self.p.fg)),
        ));
        if let Some(meta) = meta {
            spans.push(Span::styled(format!("  {meta}"), self.s(self.p.muted)));
        }
        spans.push(Span::raw(" "));
        Line::from(spans)
    }

    /// Draws a rounded card and returns its padded interior.
    fn card(
        &self,
        f: &mut Frame,
        area: Rect,
        icon: Option<&str>,
        title: &str,
        meta: Option<String>,
        tone: Option<Color>,
    ) -> Rect {
        if area.width < 2 || area.height < 2 {
            return Rect::new(area.x, area.y, 0, 0);
        }
        let mut block = self.block(tone.unwrap_or(self.p.line));
        if !title.is_empty() {
            block = block.title(self.title(icon, title, meta, tone));
        }
        let inner = block.inner(area);
        f.render_widget(block, area);
        inner
    }

    fn empty_state(&self, f: &mut Frame, area: Rect, title: &str, detail: Line<'static>) {
        if area.height == 0 {
            return;
        }
        let top = area.height.saturating_sub(3) / 2;
        let mut lines: Vec<Line> = (0..top).map(|_| Line::default()).collect();
        lines.push(Line::from(Span::styled(title.to_string(), self.b(self.p.fg))).centered());
        lines.push(Line::default());
        lines.push(detail.centered());
        f.render_widget(Paragraph::new(Text::from(lines)), area);
    }

    // -- frame ---------------------------------------------------------------

    fn header_status(&self, level: u8) -> Vec<Span<'static>> {
        let v = self.v;
        let p = self.p;
        let (glyph, label, color) = if v.connection_error.is_some() {
            (v.icons.warning, "daemon offline", p.error)
        } else if v.daemon_outdated {
            (v.icons.warning, "daemon outdated", p.warning)
        } else if v.remote {
            (v.icons.connection, "daemon", p.success)
        } else {
            (v.icons.connection, "standalone", p.accent)
        };
        let connection = [
            Span::styled(format!("{glyph} "), self.s(color)),
            Span::styled(
                label.to_string(),
                self.s(if v.connection_error.is_some() {
                    p.error
                } else if v.daemon_outdated {
                    p.warning
                } else {
                    p.muted
                }),
            ),
        ];
        let time = Span::styled(v.now.format("%H:%M").to_string(), self.b(p.fg));
        let mut spans = Vec::new();
        match level {
            0 => {
                spans.extend(connection);
                spans.push(Span::raw("   "));
                spans.push(Span::styled(
                    v.now.format("%a %d %b").to_string(),
                    self.s(p.muted),
                ));
                spans.push(Span::raw("  "));
                spans.push(time);
                spans.push(Span::raw(" "));
            }
            1 => {
                spans.extend(connection);
                spans.push(Span::raw("   "));
                spans.push(time);
                spans.push(Span::raw(" "));
            }
            2 => {
                spans.push(time);
                spans.push(Span::raw(" "));
            }
            _ => {}
        }
        spans
    }

    fn tab_text(&self, mode: u8, screen: Screen, label: &str) -> String {
        match mode {
            0 => format!("{} {label}", self.screen_icon(screen)),
            1 => label.to_string(),
            _ => self.screen_icon(screen).to_string(),
        }
    }

    fn tabs_width(&self, mode: u8) -> usize {
        if mode >= 3 {
            return 0;
        }
        2 + TABS
            .iter()
            .map(|(screen, label)| tw(&self.tab_text(mode, *screen, label)) + 2)
            .sum::<usize>()
    }

    fn header(&self, f: &mut Frame, area: Rect, hits: &mut HitAreas) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let v = self.v;
        let p = self.p;
        let y = area.y;
        let brand = vec![
            Span::styled(format!(" {} ", v.icons.timer), self.b(p.accent)),
            Span::styled("POMOTUI", self.b(p.fg)),
        ];
        let brand_w = spans_w(&brand);
        let statuses: Vec<Vec<Span<'static>>> = (0..4).map(|level| self.header_status(level)).collect();
        let width = area.width as usize;
        let combos: [(u8, usize); 10] = [
            (0, 0),
            (0, 1),
            (1, 0),
            (1, 1),
            (1, 2),
            (2, 1),
            (2, 2),
            (3, 1),
            (3, 2),
            (3, 3),
        ];
        let (mode, level) = combos
            .iter()
            .copied()
            .find(|&(mode, level)| {
                brand_w + self.tabs_width(mode) + spans_w(&statuses[level]) + 1 <= width
            })
            .unwrap_or((3, 3));

        if area.height > 1 {
            f.render_widget(Paragraph::new(self.rule(area.width)), row_at(area, 1));
        }

        let mut left = brand;
        if mode >= 3 {
            left.push(Span::styled(
                format!("  {}  {}", self.g.sep, screen_label(v.screen)),
                self.s(p.muted),
            ));
        }
        f.render_widget(Paragraph::new(Line::from(left)), row_at(area, 0));

        if mode < 3 {
            let mut x = area.x + brand_w as u16 + 2;
            for (screen, label) in TABS {
                let text = self.tab_text(mode, screen, label);
                let text_w = tw(&text) as u16;
                let tab_w = text_w + 2;
                if x + tab_w > area.right() {
                    break;
                }
                let active = v.screen == screen;
                let style = if active { self.b(p.accent) } else { self.s(p.muted) };
                f.render_widget(
                    Paragraph::new(Span::styled(format!(" {text} "), style)),
                    Rect::new(x, y, tab_w, 1),
                );
                if active && area.height > 1 {
                    f.render_widget(
                        Paragraph::new(Span::styled(
                            self.g.underline.repeat(text_w as usize),
                            self.s(p.accent),
                        )),
                        Rect::new(x + 1, y + 1, text_w, 1),
                    );
                }
                hits.add(HitTarget::Nav(screen), Rect::new(x, y, tab_w, area.height.min(2)));
                x += tab_w;
            }
        }

        let status = &statuses[level];
        let status_w = spans_w(status) as u16;
        if status_w > 0 && status_w <= area.width {
            f.render_widget(
                Paragraph::new(Line::from(status.clone())),
                Rect::new(area.right() - status_w, y, status_w, 1),
            );
        }
    }

    fn notice_line(&self, text: &str, kind: NoticeKind, width: usize) -> Line<'static> {
        let icons = &self.v.icons;
        let (glyph, color) = match kind {
            NoticeKind::Info => (icons.bullet, self.p.accent),
            NoticeKind::Success => (icons.check, self.p.success),
            NoticeKind::Warning => (icons.warning, self.p.warning),
            NoticeKind::Error => (icons.warning, self.p.error),
        };
        let badge = format!(" {glyph} ");
        let room = width.saturating_sub(tw(&badge) + 3);
        Line::from(vec![
            Span::raw(" "),
            Span::styled(
                badge,
                Style::default()
                    .fg(self.p.bg)
                    .bg(color)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::styled(
                self.fit(text, room),
                if kind == NoticeKind::Error {
                    self.s(color)
                } else {
                    self.s(self.p.fg)
                },
            ),
        ])
    }

    /// Key chips for the footer. The last hint (quit) is kept whenever it fits at all.
    /// A visible notice takes the footer's place.
    fn footer(&self, f: &mut Frame, area: Rect, hints: &[(String, String)]) {
        if area.height == 0 || area.width < 2 {
            return;
        }
        if let Some((text, kind)) = self.v.notice {
            f.render_widget(
                Paragraph::new(self.notice_line(text, kind, area.width as usize)),
                row_at(area, 0),
            );
            return;
        }
        if hints.is_empty() {
            return;
        }
        let width = area.width as usize - 1;
        let widths: Vec<usize> = hints
            .iter()
            .map(|(key, label)| self.chip_width(key, label))
            .collect();
        let last = hints.len() - 1;
        let reserve = if widths[last] <= width { widths[last] + 3 } else { 0 };
        let mut chosen = Vec::new();
        let mut used = 0;
        for index in 0..last {
            let add = widths[index] + if chosen.is_empty() { 0 } else { 3 };
            if used + add + reserve > width {
                break;
            }
            chosen.push(index);
            used += add;
        }
        let add_last = widths[last] + if chosen.is_empty() { 0 } else { 3 };
        if used + add_last <= width {
            chosen.push(last);
        }
        let mut spans = vec![Span::raw(" ")];
        for (position, index) in chosen.iter().enumerate() {
            if position > 0 {
                spans.push(Span::raw("   "));
            }
            spans.extend(self.chip(&hints[*index].0, &hints[*index].1));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), row_at(area, 0));
    }

    /// Header, footer and the padded body between them.
    fn frame(
        &self,
        f: &mut Frame,
        area: Rect,
        hits: &mut HitAreas,
        hints: &[(String, String)],
    ) -> Rect {
        if area.height < 5 {
            return area;
        }
        let rows = Layout::vertical([
            Constraint::Length(2),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .split(area);
        self.header(f, rows[0], hits);
        self.footer(f, rows[2], hints);
        let body = rows[1];
        if body.width >= 40 {
            Rect::new(body.x + 1, body.y, body.width - 2, body.height)
        } else {
            body
        }
    }

    // -- dashboard -------------------------------------------------------------

    fn dashboard_hints(&self) -> Vec<(String, String)> {
        let keys = &self.v.config.keybindings;
        vec![
            hint(&keys.toggle, "start/pause"),
            hint(&keys.reset, "reset"),
            hint(&keys.skip, "skip"),
            hint(&keys.next, "next"),
            hint(&keys.tasks, "tasks"),
            hint(&keys.history, "history"),
            hint(&keys.statistics, "stats"),
            hint(&keys.settings, "settings"),
            hint(&keys.help, "help"),
            hint(extra(self.v, "zen", "f"), "focus"),
            hint(extra(self.v, "task_switch", "/"), "switch task"),
            hint(&keys.quit, "quit"),
        ]
    }

    fn dashboard(&self, f: &mut Frame, area: Rect) -> HitAreas {
        let mut hits = HitAreas::default();
        let body = self.frame(f, area, &mut hits, &self.dashboard_hints());
        if body.width >= 94 && body.height >= 21 {
            let columns = Layout::horizontal([
                Constraint::Min(46),
                Constraint::Length(1),
                Constraint::Length(34),
            ])
            .split(body);
            self.timer_card(f, columns[0], &mut hits);
            self.sidebar(f, columns[2]);
        } else if body.width >= 60 && body.height >= 15 {
            let rows = Layout::vertical([Constraint::Min(10), Constraint::Length(3)]).split(body);
            self.timer_card(f, rows[0], &mut hits);
            self.today_strip(f, rows[1]);
        } else {
            self.timer_card(f, body, &mut hits);
        }
        hits
    }

    fn timer_card(&self, f: &mut Frame, area: Rect, hits: &mut HitAreas) {
        let status = self.v.status;
        let tone = if self.v.completion_flash || status.finished {
            Some(self.p.success)
        } else {
            None
        };
        let interval = self.v.config.timer.long_break_interval.max(1);
        let meta = Some(format!(
            "cycle {} of {interval}",
            status.cycle_position
        ));
        let inner = self.card(f, area, Some(self.v.icons.timer), "Timer", meta, tone);
        self.timer_stack(
            f,
            inner,
            StackOpts {
                head: true,
                cycle: true,
                controls: true,
                xl: true,
                zen: false,
                label_shown: false,
            },
            hits,
        );
    }

    fn started(&self) -> bool {
        let status = self.v.status;
        status.started_at.is_some() || status.remaining_seconds < status.duration_seconds
    }

    fn digit_color(&self) -> Color {
        let status = self.v.status;
        let color = self.session_color(status.session);
        if self.v.completion_flash || status.finished {
            self.p.success
        } else if status.running {
            color
        } else if self.started() {
            self.p.soft(color)
        } else {
            self.p.fg
        }
    }

    fn plan(&self, area: Rect, opts: &StackOpts, time: &str) -> Plan {
        let width = area.width as usize;
        if opts.xl && big_width(time, Digits::Xl) <= width {
            let plan = Plan::full(Digits::Xl, opts);
            if plan.height() <= area.height {
                return plan;
            }
        }
        if big_width(time, Digits::Large) <= width {
            let mut plan = Plan::full(Digits::Large, opts);
            loop {
                if plan.height() <= area.height {
                    return plan;
                }
                if !plan.degrade(false) {
                    break;
                }
            }
        }
        let mut plan = Plan::full(Digits::Text, opts);
        while plan.height() > area.height && plan.degrade(true) {}
        plan
    }

    fn timer_stack(&self, f: &mut Frame, area: Rect, opts: StackOpts, hits: &mut HitAreas) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let time = format_time(self.v.status.remaining_seconds);
        let plan = self.plan(area, &opts, &time);
        // Spare rows on tall terminals widen the gaps instead of piling up at the edges.
        let gap_count = plan.slots().iter().filter(|slot| **slot == Slot::Gap).count() as u16
            + u16::from(plan.controls && plan.gaps && !opts.zen);
        let spare = area.height.saturating_sub(plan.height());
        let extra = if plan.gaps && gap_count > 0 && spare >= gap_count + 4 {
            ((spare - 4) / gap_count).min(2)
        } else {
            0
        };
        let controls_h = plan.controls_height();
        let pinned = opts.zen;
        let total = plan.height() + extra * gap_count;
        let mut y = if pinned {
            let stack_gaps = plan.slots().iter().filter(|slot| **slot == Slot::Gap).count() as u16;
            let stack = plan.stack_height() + extra * stack_gaps;
            area.y + area.height.saturating_sub(controls_h).saturating_sub(stack) / 2
        } else {
            area.y + area.height.saturating_sub(total) / 2
        };
        let digits_w = big_width(&time, plan.digits) as u16;
        for slot in plan.slots() {
            let height = plan.slot_height(slot) + if slot == Slot::Gap { extra } else { 0 };
            let rect = Rect::new(area.x, y, area.width, height).intersection(area);
            y = y.saturating_add(height);
            if rect.height == 0 {
                continue;
            }
            match slot {
                Slot::Gap => {}
                Slot::Head => self.stack_head(f, rect, &opts, hits),
                Slot::Digits => {
                    self.stack_digits(f, rect, &time, plan.digits);
                    hits.add(HitTarget::Timer, center_width(rect, digits_w));
                }
                Slot::State => {
                    f.render_widget(
                        Paragraph::new(self.state_line(!plan.head && !opts.label_shown))
                            .alignment(Alignment::Center),
                        rect,
                    );
                }
                Slot::Progress => self.stack_progress(f, rect, digits_w),
                Slot::Cycle => self.stack_cycle(f, rect),
                Slot::Task => self.stack_task(f, rect),
            }
        }
        if plan.controls {
            let rect = if pinned {
                row_at(area, area.height - 1)
            } else {
                let y = y.saturating_add(if plan.gaps { 1 + extra } else { 0 });
                Rect::new(area.x, y, area.width, 1).intersection(area)
            };
            f.render_widget(
                Paragraph::new(self.chips(&self.control_hints(opts.zen), rect.width as usize))
                    .alignment(Alignment::Center),
                rect,
            );
        }
    }

    fn stack_head(&self, f: &mut Frame, rect: Rect, opts: &StackOpts, hits: &mut HitAreas) {
        let status = self.v.status;
        let color = self.session_color(status.session);
        if opts.zen {
            let label = status.session.label().to_uppercase();
            let spaced: String = label
                .chars()
                .map(|character| {
                    if character == ' ' {
                        "  ".to_string()
                    } else {
                        character.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join(" ");
            let text = if tw(&spaced) <= rect.width as usize { spaced } else { label };
            f.render_widget(
                Paragraph::new(Span::styled(text, self.b(color))).alignment(Alignment::Center),
                rect,
            );
            return;
        }
        let keys = &self.v.config.keybindings;
        let items = [
            (SessionKind::Work, keys.work.as_str()),
            (SessionKind::ShortBreak, keys.short_break.as_str()),
            (SessionKind::LongBreak, keys.long_break.as_str()),
        ];
        // Each button records its column span so clicks can switch sessions.
        let build = |with_keys: bool| -> (Vec<Span<'static>>, Vec<(SessionKind, usize, usize)>) {
            let mut spans = Vec::new();
            let mut buttons = Vec::new();
            for (index, (session, key)) in items.iter().enumerate() {
                if index > 0 {
                    spans.push(Span::raw("  "));
                }
                let start = spans_w(&spans);
                let active = *session == status.session;
                if active {
                    let style = Style::default()
                        .fg(self.p.bg)
                        .bg(self.session_color(*session))
                        .add_modifier(Modifier::BOLD);
                    let text = if with_keys {
                        format!(" {} {} ", self.key(key), session.label())
                    } else {
                        format!(" {} ", session.label())
                    };
                    spans.push(Span::styled(text, style));
                } else {
                    spans.push(Span::raw(" "));
                    if with_keys {
                        spans.push(Span::styled(
                            format!("{} ", self.key(key)),
                            self.s(self.p.faint),
                        ));
                    }
                    spans.push(Span::styled(session.label(), self.s(self.p.muted)));
                    spans.push(Span::raw(" "));
                }
                buttons.push((*session, start, spans_w(&spans) - start));
            }
            (spans, buttons)
        };
        let width = rect.width as usize;
        let (mut spans, mut buttons) = build(true);
        if spans_w(&spans) > width {
            (spans, buttons) = build(false);
        }
        if spans_w(&spans) > width {
            buttons.clear();
            spans = vec![Span::styled(
                format!(" {} ", status.session.label()),
                Style::default()
                    .fg(self.p.bg)
                    .bg(color)
                    .add_modifier(Modifier::BOLD),
            )];
        }
        let left = rect.x + (rect.width as usize).saturating_sub(spans_w(&spans)) as u16 / 2;
        for (session, start, button_w) in buttons {
            hits.add(
                HitTarget::Session(session),
                Rect::new(left + start as u16, rect.y, button_w as u16, 1).intersection(rect),
            );
        }
        f.render_widget(
            Paragraph::new(Line::from(spans)).alignment(Alignment::Center),
            rect,
        );
    }

    fn stack_digits(&self, f: &mut Frame, rect: Rect, time: &str, size: Digits) {
        let style = self.b(self.digit_color());
        let lines: Vec<Line> = if size == Digits::Text {
            vec![Line::from(Span::styled(time.to_string(), style))]
        } else {
            big_lines(time, size, self.g.pixel)
                .into_iter()
                .map(|line| Line::from(Span::styled(line, style)))
                .collect()
        };
        f.render_widget(
            Paragraph::new(Text::from(lines)).alignment(Alignment::Center),
            rect,
        );
    }

    fn state_line(&self, with_label: bool) -> Line<'static> {
        let v = self.v;
        let p = self.p;
        let status = v.status;
        let color = self.session_color(status.session);
        let sep = format!("  {}  ", self.g.sep);
        let mut spans = Vec::new();
        if with_label {
            spans.push(Span::styled(
                format!(
                    "{} {}",
                    self.session_icon(status.session),
                    status.session.label()
                ),
                self.b(color),
            ));
            spans.push(Span::styled(sep.clone(), self.s(p.faint)));
        }
        if v.completion_flash {
            spans.push(Span::styled(
                format!("{}  SESSION COMPLETE", v.icons.check),
                self.b(p.success),
            ));
        } else if status.finished {
            spans.push(Span::styled(
                format!("{}  COMPLETE", v.icons.check),
                self.b(p.success),
            ));
            spans.push(Span::styled(sep, self.s(p.faint)));
            spans.push(Span::styled("ready for the next session", self.s(p.muted)));
        } else if status.running {
            let pulse = if v.animation_phase == 0 { color } else { p.soft(color) };
            spans.push(Span::styled(format!("{} ", v.icons.play), self.b(pulse)));
            spans.push(Span::styled("RUNNING", self.b(color)));
            let ends = v.now
                + chrono::Duration::seconds(
                    i64::try_from(status.remaining_seconds).unwrap_or(i64::MAX / 2_000),
                );
            spans.push(Span::styled(sep, self.s(p.faint)));
            spans.push(Span::styled(
                format!("ends {}", ends.format("%H:%M")),
                self.s(p.muted),
            ));
        } else if self.started() {
            spans.push(Span::styled(
                format!("{}  PAUSED", v.icons.pause),
                self.b(p.warning),
            ));
            spans.push(Span::styled(sep, self.s(p.faint)));
            spans.push(Span::styled(
                format!(
                    "{:.0}% done",
                    percent(status.remaining_seconds, status.duration_seconds) * 100.0
                ),
                self.s(p.muted),
            ));
        } else {
            spans.push(Span::styled("READY", self.b(p.muted)));
            spans.push(Span::styled(sep, self.s(p.faint)));
            spans.push(Span::styled(
                format!("{} session", format_duration(status.duration_seconds)),
                self.s(p.muted),
            ));
        }
        Line::from(spans)
    }

    fn stack_progress(&self, f: &mut Frame, rect: Rect, digits_w: u16) {
        let status = self.v.status;
        let ratio = percent(status.remaining_seconds, status.duration_seconds);
        let label = format!("{:>3.0}%", ratio * 100.0);
        let color = if status.finished {
            self.p.success
        } else {
            self.session_color(status.session)
        };
        let line = if rect.width < 14 {
            Line::from(Span::styled(label, self.s(self.p.muted)))
        } else {
            let bar_w = digits_w
                .max(24)
                .min(60)
                .min(rect.width.saturating_sub(6));
            let mut spans = self.progress_spans(ratio, bar_w, color);
            spans.push(Span::styled(format!("  {label}"), self.s(self.p.muted)));
            Line::from(spans)
        };
        f.render_widget(Paragraph::new(line).alignment(Alignment::Center), rect);
    }

    fn stack_cycle(&self, f: &mut Frame, rect: Rect) {
        let v = self.v;
        let status = v.status;
        let interval = v.config.timer.long_break_interval.max(1);
        let filled = (status.completed_work_sessions % interval) as usize;
        let color = self.session_color(status.session);
        let text = format!(
            "Cycle {} of {interval}   {}   {} completed",
            status.cycle_position, self.g.sep, status.completed_work_sessions
        );
        let dots_w = interval as usize * 2;
        let mut spans = Vec::new();
        if dots_w + tw(&text) + 3 <= rect.width as usize {
            for index in 0..interval as usize {
                let (glyph, style) = if index < filled {
                    (v.icons.dot, self.s(color))
                } else {
                    (v.icons.dot_empty, self.s(self.p.faint))
                };
                spans.push(Span::styled(format!("{glyph} "), style));
            }
            spans.push(Span::raw("  "));
        }
        spans.push(Span::styled(text, self.s(self.p.muted)));
        f.render_widget(
            Paragraph::new(Line::from(spans)).alignment(Alignment::Center),
            rect,
        );
    }

    fn stack_task(&self, f: &mut Frame, rect: Rect) {
        let v = self.v;
        let p = self.p;
        let width = rect.width as usize;
        let mut spans = vec![Span::styled(
            format!("{} ", v.icons.focus),
            self.s(self.session_color(v.status.session)),
        )];
        if let Some(name) = v.status.task.clone() {
            if let Some(subject) = self.note_subject(&name)
                && tw(&subject) + tw(&name) + 24 <= width
            {
                spans.push(Span::styled(subject.clone(), self.s(self.subject_color(&subject))));
                spans.push(Span::styled(format!(" {} ", self.g.chevron_right), self.s(p.faint)));
            }
            let (count, _) = task_stats(v.history, &name);
            let target = v
                .tasks
                .iter()
                .find(|task| task.name.eq_ignore_ascii_case(&name))
                .and_then(|task| task.target_pomodoros);
            let mut tail = Vec::new();
            if let Some(target) = target {
                tail.push(Span::styled(
                    format!("   {count}/{target}  "),
                    self.s(p.success),
                ));
                tail.extend(self.progress_spans(
                    ratio_u64(u64::from(count), u64::from(target)),
                    8,
                    p.success,
                ));
            } else {
                tail.push(Span::styled(
                    format!("   {count} pomodoros"),
                    self.s(p.muted),
                ));
            }
            let fixed = spans_w(&spans);
            let tail_w = spans_w(&tail);
            if fixed + tw(&name) + tail_w > width {
                let room = width.saturating_sub(fixed + tail_w);
                if room >= 8 {
                    spans.push(Span::styled(self.fit(&name, room), self.b(p.fg)));
                    spans.extend(tail);
                } else {
                    spans.push(Span::styled(
                        self.fit(&name, width.saturating_sub(fixed)),
                        self.b(p.fg),
                    ));
                }
            } else {
                spans.push(Span::styled(name, self.b(p.fg)));
                spans.extend(tail);
            }
        } else {
            spans.push(Span::styled("No task selected", self.s(p.muted)));
            let suffix = vec![
                Span::styled(format!("   {}   ", self.g.sep), self.s(p.faint)),
                Span::styled(
                    self.key(&v.config.keybindings.tasks),
                    self.b(p.accent),
                ),
                Span::styled(" choose a task", self.s(p.muted)),
            ];
            if spans_w(&spans) + spans_w(&suffix) <= width {
                spans.extend(suffix);
            }
        }
        f.render_widget(
            Paragraph::new(Line::from(spans)).alignment(Alignment::Center),
            rect,
        );
    }

    fn control_hints(&self, zen: bool) -> Vec<(String, String)> {
        let keys = &self.v.config.keybindings;
        let status = self.v.status;
        if zen {
            return vec![
                hint(&keys.toggle, "start/pause"),
                hint(extra(self.v, "zen", "f"), "exit focus"),
                hint(&keys.quit, "quit"),
            ];
        }
        if status.finished {
            vec![
                hint(&keys.toggle, "restart"),
                hint(&keys.next, "next session"),
                hint(&keys.tasks, "tasks"),
            ]
        } else {
            vec![
                hint(
                    &keys.toggle,
                    if status.running { "pause" } else { "start" },
                ),
                hint(&keys.reset, "reset"),
                hint(&keys.skip, "skip"),
                hint(&keys.tasks, "tasks"),
            ]
        }
    }

    fn sidebar(&self, f: &mut Frame, area: Rect) {
        let rows = Layout::vertical([
            Constraint::Length(9),
            Constraint::Length(6),
            Constraint::Min(6),
        ])
        .split(area);
        self.today_card(f, rows[0]);
        self.task_card(f, rows[1]);
        self.week_card(f, rows[2]);
    }

    fn metric_line(&self, mut left: Vec<Span<'static>>, ratio: f64, width: usize) -> Line<'static> {
        let pct = format!("{:.0}%", ratio * 100.0);
        let used = spans_w(&left) + tw(&pct);
        if used < width {
            left.push(Span::raw(" ".repeat(width - used)));
            left.push(Span::styled(pct, self.s(self.p.muted)));
        }
        Line::from(left)
    }

    fn today_card(&self, f: &mut Frame, area: Rect) {
        let v = self.v;
        let p = self.p;
        let inner = self.card(f, area, Some(v.icons.goal), "Today", None, None);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let today = v.now.date_naive();
        let daily = analytics::summarize(v.history, today, today);
        let goal = v.config.goals.daily_pomodoros.max(1);
        let focus_goal = u64::from(v.config.goals.daily_focus_minutes.max(1));
        let width = inner.width as usize;
        let pomodoro_ratio = ratio_u64(u64::from(daily.pomodoros), u64::from(goal));
        let focus_ratio = ratio_u64(daily.focus_seconds / 60, focus_goal);
        let spacious = inner.height >= 7;
        let mut lines = vec![
            self.metric_line(
                vec![
                    Span::styled(daily.pomodoros.to_string(), self.b(p.success)),
                    Span::styled(format!(" / {goal} pomodoros"), self.s(p.muted)),
                ],
                pomodoro_ratio,
                width,
            ),
            Line::from(self.progress_spans(pomodoro_ratio, inner.width, p.success)),
        ];
        if spacious {
            lines.push(Line::default());
        }
        lines.push(self.metric_line(
            vec![
                Span::styled(format!("{}m", daily.focus_seconds / 60), self.b(p.accent)),
                Span::styled(format!(" / {focus_goal}m focus"), self.s(p.muted)),
            ],
            focus_ratio,
            width,
        ));
        lines.push(Line::from(self.progress_spans(focus_ratio, inner.width, p.accent)));
        if spacious {
            lines.push(Line::default());
        }
        let mut streak = vec![
            Span::styled(format!("{} ", v.icons.streak), self.s(p.warning)),
            Span::styled(
                format!("{} day streak", analytics::current_streak(v.history)),
                self.s(p.fg),
            ),
        ];
        let breaks = Span::styled(
            format!(
                "  {}  {} short {} {} long",
                self.g.sep, daily.short_breaks, self.g.sep, daily.long_breaks
            ),
            self.s(p.muted),
        );
        if spans_w(&streak) + breaks.width() <= width {
            streak.push(breaks);
        }
        lines.push(Line::from(streak));
        f.render_widget(Paragraph::new(Text::from(lines)), inner);
    }

    fn task_card(&self, f: &mut Frame, area: Rect) {
        let v = self.v;
        let p = self.p;
        let subject = v
            .status
            .task
            .as_deref()
            .and_then(|name| self.note_subject(name));
        let inner = self.card(f, area, Some(v.icons.focus), "Current task", None, None);
        if let Some(subject) = &subject
            && area.width > 20
        {
            // The subject sits in the title, in its own color.
            let title_w = tw(&format!(" {} Current task ", v.icons.focus)) as u16;
            let text = self.fit(subject, (area.width as usize).saturating_sub(title_w as usize + 6));
            f.render_widget(
                Paragraph::new(Span::styled(format!(" {text} "), self.b(self.subject_color(subject)))),
                Rect::new(area.x + 1 + title_w, area.y, tw(&text) as u16 + 2, 1).intersection(area),
            );
        }
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let width = inner.width as usize;
        let mut lines = Vec::new();
        if let Some(name) = v.status.task.clone() {
            let (count, focus) = task_stats(v.history, &name);
            let target = v
                .tasks
                .iter()
                .find(|task| task.name.eq_ignore_ascii_case(&name))
                .and_then(|task| task.target_pomodoros);
            lines.push(Line::from(Span::styled(self.fit(&name, width), self.b(p.fg))));
            let task = v.all_tasks.iter().find(|task| task.name.eq_ignore_ascii_case(&name));
            if let Some(due) = task.and_then(|task| task.due)
                && !task.is_some_and(|task| task.completed)
            {
                let (label, color) = due_label(&p, due, self.today(), false);
                lines.push(Line::from(vec![
                    Span::styled("due ", self.s(p.muted)),
                    Span::styled(label, self.b(color)),
                ]));
            }
            if let Some(target) = target {
                lines.push(Line::from(Span::styled(
                    self.fit(
                        &format!(
                            "{count} of {target} pomodoros  {}  {}",
                            self.g.sep,
                            format_focus(focus)
                        ),
                        width,
                    ),
                    self.s(p.muted),
                )));
                lines.push(Line::from(self.progress_spans(
                    ratio_u64(u64::from(count), u64::from(target)),
                    inner.width,
                    p.success,
                )));
            } else {
                lines.push(Line::from(Span::styled(
                    self.fit(
                        &format!("{count} pomodoros  {}  {}", self.g.sep, format_focus(focus)),
                        width,
                    ),
                    self.s(p.muted),
                )));
                lines.push(Line::from(vec![
                    Span::styled("No target ", self.s(p.faint)),
                    Span::styled(self.g.sep, self.s(p.faint)),
                    Span::styled(" set one in Tasks", self.s(p.faint)),
                ]));
            }
        } else {
            lines.push(Line::from(Span::styled("No task selected", self.s(p.muted))));
            lines.push(Line::from(vec![
                Span::styled(self.key(&v.config.keybindings.tasks), self.b(p.accent)),
                Span::styled(" open the task manager", self.s(p.faint)),
            ]));
        }
        f.render_widget(Paragraph::new(Text::from(lines)), inner);
    }

    fn week_columns(&self) -> Vec<(String, u64, String, bool)> {
        let v = self.v;
        let today = v.now.date_naive();
        (0..7)
            .rev()
            .map(|offset| {
                let day = today - chrono::Duration::days(offset);
                let minutes = analytics::summarize(v.history, day, day).focus_seconds / 60;
                (
                    day.format("%a").to_string(),
                    minutes,
                    if minutes > 0 {
                        minutes.to_string()
                    } else {
                        String::new()
                    },
                    offset == 0,
                )
            })
            .collect()
    }

    fn week_card(&self, f: &mut Frame, area: Rect) {
        let inner = self.card(
            f,
            area,
            Some(self.v.icons.statistics),
            "This week",
            Some("focus min".into()),
            None,
        );
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        self.column_chart(f, inner, &self.week_columns());
    }

    /// Vertical bars with eighth-block precision, value labels and axis labels.
    fn column_chart(&self, f: &mut Frame, area: Rect, columns: &[(String, u64, String, bool)]) {
        if area.width == 0 || area.height == 0 || columns.is_empty() {
            return;
        }
        let p = self.p;
        let count = columns.len() as u16;
        let slot = (area.width / count).max(1);
        let x0 = area.x + area.width.saturating_sub(slot * count) / 2;
        let show_labels = area.height >= 2;
        let show_values = area.height >= 4;
        let chart_h = area.height - u16::from(show_labels) - u16::from(show_values);
        let max = columns
            .iter()
            .map(|column| column.1)
            .max()
            .unwrap_or(0)
            .max(1);
        let bar_w = (slot * 3 / 5).clamp(1, 6);
        let soft = mix(p.accent, p.bg, 0.40).unwrap_or(p.border);
        let label_slot = slot.saturating_sub(u16::from(slot > 2)) as usize;
        let texts: Vec<(String, String)> = columns
            .iter()
            .map(|(label, _, value, _)| {
                let label = if tw(label) > label_slot {
                    label.chars().take(1).collect()
                } else {
                    label.clone()
                };
                let value = if tw(value) >= slot as usize {
                    String::new()
                } else {
                    value.clone()
                };
                (label, value)
            })
            .collect();
        let buf = f.buffer_mut();
        for (index, (_, value, _, highlight)) in columns.iter().enumerate() {
            let slot_x = x0 + slot * index as u16;
            if slot_x >= area.right() {
                break;
            }
            let bar_x = slot_x + (slot - bar_w) / 2;
            let color = if *highlight { p.accent } else { soft };
            let total = u64::from(chart_h) * 8;
            let mut filled = (value * total + max / 2) / max;
            if *value > 0 && filled == 0 {
                filled = 1;
            }
            for level_row in 0..chart_h {
                let y = area.y + chart_h - 1 - level_row;
                let level = filled
                    .saturating_sub(u64::from(level_row) * 8)
                    .min(8) as usize;
                let (character, style) = if level == 0 {
                    if level_row == 0 {
                        (self.g.baseline, Style::default().fg(p.faint))
                    } else {
                        continue;
                    }
                } else {
                    (self.g.columns[level], Style::default().fg(color))
                };
                for dx in 0..bar_w {
                    let x = bar_x + dx;
                    if x < area.right()
                        && let Some(cell) = buf.cell_mut((x, y))
                    {
                        cell.set_char(character).set_style(style);
                    }
                }
            }
            let (label, value_text) = &texts[index];
            let mut y = area.y + chart_h;
            if show_values {
                if !value_text.is_empty() && y < area.bottom() {
                    let x = slot_x + (slot - tw(value_text) as u16) / 2;
                    let style = if *highlight {
                        Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(p.muted)
                    };
                    if x < area.right() {
                        buf.set_stringn(x, y, value_text, (area.right() - x) as usize, style);
                    }
                }
                y += 1;
            }
            if show_labels && y < area.bottom() {
                let label_w = tw(label) as u16;
                let x = slot_x + slot.saturating_sub(label_w) / 2;
                let style = if *highlight {
                    Style::default().fg(p.fg).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(p.faint)
                };
                if x < area.right() {
                    buf.set_stringn(x, y, label, (area.right() - x) as usize, style);
                }
            }
        }
    }

    fn today_strip(&self, f: &mut Frame, area: Rect) {
        let v = self.v;
        let p = self.p;
        let inner = self.card(f, area, Some(v.icons.goal), "Today", None, None);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let today = v.now.date_naive();
        let daily = analytics::summarize(v.history, today, today);
        let sep = Span::styled(format!("   {}   ", self.g.sep), self.s(p.faint));
        let mut spans = vec![
            Span::styled(format!("{} ", v.icons.work), self.s(p.accent)),
            Span::styled(daily.pomodoros.to_string(), self.b(p.success)),
            Span::styled(
                format!(" / {} pomodoros", v.config.goals.daily_pomodoros),
                self.s(p.muted),
            ),
            sep.clone(),
            Span::styled(format!("{} ", v.icons.clock), self.s(p.accent)),
            Span::styled(format!("{}m", daily.focus_seconds / 60), self.b(p.accent)),
            Span::styled(
                format!(" / {}m focus", v.config.goals.daily_focus_minutes),
                self.s(p.muted),
            ),
        ];
        let more = vec![
            sep.clone(),
            Span::styled(format!("{} ", v.icons.streak), self.s(p.warning)),
            Span::styled(
                format!("{} day streak", analytics::current_streak(v.history)),
                self.s(p.fg),
            ),
            sep,
            Span::styled(
                format!(
                    "{} short {} {} long",
                    daily.short_breaks, self.g.sep, daily.long_breaks
                ),
                self.s(p.muted),
            ),
        ];
        if spans_w(&spans) + spans_w(&more) <= inner.width as usize {
            spans.extend(more);
        }
        f.render_widget(
            Paragraph::new(Line::from(spans)).alignment(Alignment::Center),
            inner,
        );
    }

    /// Overlays a notice on the last row for layouts without a footer.
    fn overlay_notice(&self, f: &mut Frame, area: Rect) {
        if let Some((text, kind)) = self.v.notice
            && area.height >= 3
        {
            let row = row_at(area, area.height - 1);
            f.render_widget(Clear, row);
            f.render_widget(Block::default().style(self.base()), row);
            f.render_widget(
                Paragraph::new(self.notice_line(text, kind, row.width as usize)),
                row,
            );
        }
    }

    fn zen(&self, f: &mut Frame, area: Rect, hits: &mut HitAreas) {
        let margin_x = if area.width > 20 { 2 } else { 0 };
        let margin_y = if area.height > 10 { 1 } else { 0 };
        let inner = Rect::new(
            area.x + margin_x,
            area.y + margin_y,
            area.width.saturating_sub(margin_x * 2),
            area.height.saturating_sub(margin_y * 2),
        );
        self.timer_stack(
            f,
            inner,
            StackOpts {
                head: true,
                cycle: false,
                controls: true,
                xl: true,
                zen: true,
                label_shown: false,
            },
            hits,
        );
        self.overlay_notice(f, area);
    }

    fn compact(&self, f: &mut Frame, area: Rect, hits: &mut HitAreas) {
        let v = self.v;
        let status = v.status;
        let word = if status.finished {
            "complete"
        } else if status.running {
            "running"
        } else {
            "paused"
        };
        if area.width < 14 || area.height < 3 {
            f.render_widget(
                Paragraph::new(format!("{} {word}", format_time(status.remaining_seconds)))
                    .style(self.base()),
                area,
            );
            return;
        }
        let color = self.session_color(status.session);
        let tone = if v.completion_flash || status.finished {
            self.p.success
        } else {
            color
        };
        let inner = self.card(
            f,
            area,
            Some(self.session_icon(status.session)),
            status.session.label(),
            Some(word.to_string()),
            Some(tone),
        );
        self.timer_stack(
            f,
            inner,
            StackOpts {
                head: false,
                cycle: false,
                controls: inner.width >= 42,
                xl: false,
                zen: false,
                label_shown: true,
            },
            hits,
        );
        self.overlay_notice(f, area);
    }

    fn recovery(&self, f: &mut Frame, area: Rect) {
        let v = self.v;
        let p = self.p;
        let card = centered(area, 66, 15);
        f.render_widget(Clear, card);
        let inner = self.card(
            f,
            card,
            Some(v.icons.warning),
            "Session recovery",
            None,
            Some(p.warning),
        );
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let keys = &v.config.keybindings;
        let option = |key: &str, label: &str, color: Color| -> Line<'static> {
            Line::from(vec![
                Span::styled(
                    format!(" {} ", self.key(key)),
                    Style::default()
                        .fg(p.bg)
                        .bg(color)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("  {label}"), self.s(p.fg)),
            ])
        };
        let options = [
            option(&keys.reset, "Keep this session", p.warning),
            option(&keys.skip, "Discard and record as abandoned", p.error),
            option(&keys.quit, "Quit", p.border),
        ];
        let options_w = options.iter().map(Line::width).max().unwrap_or(0);
        let mut lines = vec![
            Line::default(),
            Line::from(Span::styled(
                "A previous session was recovered",
                self.b(p.warning),
            ))
            .centered(),
            Line::from(Span::styled(
                "Choose whether to continue it or let it go.",
                self.s(p.muted),
            ))
            .centered(),
            Line::default(),
            Line::from(vec![
                Span::styled(
                    format!("{} ", self.session_icon(v.status.session)),
                    self.s(self.session_color(v.status.session)),
                ),
                Span::styled(v.status.session.label(), self.b(p.fg)),
                Span::styled(format!("  {}  ", self.g.sep), self.s(p.faint)),
                Span::styled(format_time(v.status.remaining_seconds), self.b(p.fg)),
                Span::styled(" remaining", self.s(p.muted)),
            ])
            .centered(),
            Line::from(vec![
                Span::styled("Task  ", self.s(p.muted)),
                Span::styled(
                    self.fit(
                        v.status.task.as_deref().unwrap_or("no task"),
                        inner.width.saturating_sub(8) as usize,
                    ),
                    self.s(p.fg),
                ),
            ])
            .centered(),
            Line::default(),
        ];
        let indent = (inner.width as usize).saturating_sub(options_w) / 2;
        for option in options {
            let mut spans = vec![Span::raw(" ".repeat(indent))];
            spans.extend(option.spans);
            lines.push(Line::from(spans));
        }
        f.render_widget(Paragraph::new(Text::from(lines)), inner);
    }

    // -- tasks -----------------------------------------------------------------

    fn tasks(&self, f: &mut Frame, area: Rect) -> HitAreas {
        let mut hits = HitAreas::default();
        let v = self.v;
        let hints = vec![
            hint("esc", "back"),
            hint(extra(v, "select", "enter"), "select"),
            hint("left/right", "subject"),
            hint(extra(v, "task_add", "a"), "add"),
            hint(extra(v, "task_rename", "r"), "rename"),
            hint(extra(v, "task_delete", "d"), "delete"),
            hint(extra(v, "task_complete", "x"), "complete"),
            hint(extra(v, "task_target", "g"), "target"),
            hint(extra(v, "task_filter", "f"), "filter"),
            hint(extra(v, "task_sort", "o"), "sort"),
            hint(&v.config.keybindings.quit, "quit"),
        ];
        let hints: Vec<_> = if v.subjects.is_empty() {
            hints.into_iter().filter(|(_, label)| label != "subject").collect()
        } else {
            hints
        };
        let body = self.frame(f, area, &mut hits, &hints);
        let mut list = body;
        let sidebar = !v.subjects.is_empty() && body.width >= 70;
        if sidebar {
            let columns = Layout::horizontal([
                Constraint::Length(24),
                Constraint::Length(1),
                Constraint::Min(0),
            ])
            .split(body);
            self.subject_sidebar(f, columns[0], &mut hits);
            list = columns[2];
        }
        if list.width >= 82 {
            let columns = Layout::horizontal([
                Constraint::Min(42),
                Constraint::Length(1),
                Constraint::Length(36),
            ])
            .split(list);
            self.task_list(f, columns[0], &mut hits, sidebar);
            self.task_detail(f, columns[2]);
        } else {
            self.task_list(f, list, &mut hits, sidebar);
        }
        hits
    }

    fn selected_folder(&self) -> usize {
        self.v
            .task_folder
            .and_then(|folder| {
                self.v
                    .subjects
                    .iter()
                    .position(|subject| subject.name.eq_ignore_ascii_case(folder))
            })
            .map_or(0, |index| index + 1)
    }

    fn subject_sidebar(&self, f: &mut Frame, area: Rect, hits: &mut HitAreas) {
        let v = self.v;
        let p = self.p;
        let inner = self.card(f, area, None, "Subjects", None, None);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let today = self.today();
        let overdue = |subject: Option<&str>| {
            v.all_tasks.iter().any(|task| {
                !task.completed
                    && task.due.is_some_and(|due| due < today)
                    && subject.is_none_or(|name| task.subject().eq_ignore_ascii_case(name))
            })
        };
        let open_total = v.all_tasks.iter().filter(|task| !task.completed).count();
        let mut rows = vec![("All".to_string(), open_total, false, overdue(None))];
        for subject in v.subjects {
            rows.push((
                subject.name.clone(),
                subject.open,
                subject.file.is_none(),
                overdue(Some(&subject.name)),
            ));
        }
        let selected = self.selected_folder();
        let height = inner.height as usize;
        let offset = selected.saturating_sub(height.saturating_sub(1));
        let width = inner.width as usize;
        for (row, (name, open, local, late)) in rows.iter().enumerate().skip(offset).take(height) {
            let rect = row_at(inner, (row - offset) as u16);
            let is_selected = row == selected;
            let count = if *open == 0 {
                String::new()
            } else {
                open.to_string()
            };
            let dot = row > 0;
            let name_w = width.saturating_sub(3 + tw(&count) + if dot { 2 } else { 0 });
            let name_style = if is_selected {
                self.b(p.fg)
            } else if *local || row == 0 {
                self.s(p.muted)
            } else {
                self.s(p.fg)
            };
            let count_color = if *late {
                p.error
            } else if is_selected {
                p.accent
            } else {
                p.faint
            };
            let mut spans = vec![
                Span::styled(if is_selected { self.g.select } else { " " }, self.s(p.accent)),
                Span::raw(" "),
            ];
            if dot {
                let color = if *local { p.faint } else { self.subject_color(name) };
                spans.push(Span::styled(format!("{} ", v.icons.dot), self.s(color)));
            }
            spans.push(Span::styled(self.pad(name, name_w), name_style));
            spans.push(Span::styled(
                format!("{count:>width$}", width = tw(&count) + 1),
                if *late { self.b(count_color) } else { self.s(count_color) },
            ));
            if is_selected {
                f.buffer_mut().set_style(rect, Style::default().bg(p.select));
            }
            f.render_widget(Paragraph::new(Line::from(spans)), rect);
            hits.add(HitTarget::Folder(row), rect);
        }
    }

    fn toolbar(&self, items: Vec<(&str, Span<'static>)>) -> Line<'static> {
        let mut spans = Vec::new();
        for (index, (label, value)) in items.into_iter().enumerate() {
            if index > 0 {
                spans.push(Span::styled(format!("   {}   ", self.g.sep), self.s(self.p.faint)));
            }
            spans.push(Span::styled(format!("{label} "), self.s(self.p.muted)));
            spans.push(value);
        }
        Line::from(spans)
    }

    fn task_list(&self, f: &mut Frame, area: Rect, hits: &mut HitAreas, sidebar: bool) {
        let v = self.v;
        let p = self.p;
        let inner = self.card(
            f,
            area,
            Some(v.icons.tasks),
            v.task_folder.unwrap_or("Tasks"),
            Some(format!("{} shown", v.tasks.len())),
            None,
        );
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let mut y = 0;
        if inner.height >= 4 {
            let filter = if v.task_filter.is_empty() {
                Span::styled("none", self.s(p.faint))
            } else {
                Span::styled(format!("\"{}\"", v.task_filter), self.b(p.accent))
            };
            let mut items = vec![
                ("filter", filter),
                ("sort", Span::styled(sort_label(v.task_sort), self.s(p.fg))),
            ];
            // Without the sidebar (narrow terminals) the toolbar names the subject instead.
            if !v.subjects.is_empty() && !sidebar {
                items.insert(
                    0,
                    (
                        "subject",
                        Span::styled(v.task_folder.unwrap_or("All").to_string(), self.b(p.accent)),
                    ),
                );
            }
            f.render_widget(Paragraph::new(self.toolbar(items)), row_at(inner, 0));
            y = if inner.height >= 8 { 2 } else { 1 };
        }
        let table = Rect::new(inner.x, inner.y + y, inner.width, inner.height - y);
        if v.tasks.is_empty() {
            let detail = if v.task_filter.is_empty() {
                Line::from(vec![
                    Span::styled("Press ", self.s(p.muted)),
                    Span::styled(self.key(&extra(v, "task_add", "a")), self.b(p.accent)),
                    Span::styled(" to create your first task", self.s(p.muted)),
                ])
            } else {
                Line::from(vec![
                    Span::styled("Nothing matches the filter ", self.s(p.muted)),
                    Span::styled(format!("{} ", self.g.sep), self.s(p.faint)),
                    Span::styled(self.key(&extra(v, "task_filter", "f")), self.b(p.accent)),
                    Span::styled(" to change it", self.s(p.muted)),
                ])
            };
            let detail = match v.task_folder {
                Some(folder) if v.task_filter.is_empty() => {
                    let note = v
                        .subjects
                        .iter()
                        .find(|subject| subject.name.eq_ignore_ascii_case(folder))
                        .is_some_and(|subject| subject.file.is_some());
                    Line::from(vec![
                        Span::styled("Press ", self.s(p.muted)),
                        Span::styled(self.key(&extra(v, "task_add", "a")), self.b(p.accent)),
                        Span::styled(
                            if note {
                                format!(" to add a task to {folder}.md")
                            } else {
                                " to add a task".to_string()
                            },
                            self.s(p.muted),
                        ),
                    ])
                }
                _ => detail,
            };
            let title = if !v.task_filter.is_empty() {
                "No matching tasks"
            } else if v.task_folder.is_some() {
                "Nothing here yet"
            } else {
                "No tasks yet"
            };
            self.empty_state(f, table, title, detail);
            return;
        }
        if table.height == 0 {
            return;
        }
        let width = table.width as usize;
        let progress_w = 15;
        let (subject_w, due_w, focus_w, state_w) = (14, 11, 8, 8);
        let mut show_subject = v.task_folder.is_none() && self.has_note_subjects();
        let mut show_due = v.tasks.iter().any(|task| task.due.is_some());
        let (mut show_focus, mut show_state) = (true, true);
        // Columns give way, least useful first, until the name has room. The ○ / ● / ✓
        // marker already shows state, so STATE goes first.
        let used = |subject: bool, due: bool, focus: bool, state: bool| {
            4 + progress_w
                + usize::from(subject) * subject_w
                + usize::from(due) * due_w
                + usize::from(focus) * focus_w
                + usize::from(state) * state_w
        };
        const MIN_NAME: usize = 18;
        for step in 0..4 {
            if width.saturating_sub(used(show_subject, show_due, show_focus, show_state)) >= MIN_NAME {
                break;
            }
            match step {
                0 => show_state = false,
                1 => show_focus = false,
                2 => show_subject = false,
                _ => show_due = false,
            }
        }
        let subject_w = if show_subject { subject_w } else { 0 };
        let due_w = if show_due { due_w } else { 0 };
        let focus_w = if show_focus { focus_w } else { 0 };
        let state_w = if show_state { state_w } else { 0 };
        let name_w = width.saturating_sub(4 + subject_w + due_w + progress_w + focus_w + state_w);
        let today = self.today();
        let header_style = self.b(p.muted);
        let mut header = vec![
            Span::raw("    "),
            Span::styled(self.pad("TASK", name_w), header_style),
        ];
        if show_subject {
            header.push(Span::styled(self.pad("SUBJECT", subject_w), header_style));
        }
        if show_due {
            header.push(Span::styled(self.pad("DUE", due_w), header_style));
        }
        header.push(Span::styled(self.pad("POMODOROS", progress_w), header_style));
        if show_focus {
            header.push(Span::styled(self.pad("FOCUS", focus_w), header_style));
        }
        if show_state {
            header.push(Span::styled(self.pad("STATE", state_w), header_style));
        }
        f.render_widget(Paragraph::new(Line::from(header)), row_at(table, 0));
        let visible_rows = table.height.saturating_sub(1) as usize;
        let selected = v.selected.min(v.tasks.len().saturating_sub(1));
        let offset = selected.saturating_sub(visible_rows.saturating_sub(1));
        for row in 0..visible_rows {
            let index = offset + row;
            let Some(task) = v.tasks.get(index) else {
                break;
            };
            let rect = row_at(table, 1 + row as u16);
            let is_selected = index == selected;
            let active = v.status.task.as_deref() == Some(task.name.as_str());
            let (count, focus) = task_stats(v.history, &task.name);
            let (glyph, glyph_style) = if task.completed {
                (v.icons.check, self.s(p.success))
            } else if active {
                (v.icons.dot, self.s(p.accent))
            } else {
                (v.icons.dot_empty, self.s(p.faint))
            };
            let mut name_style = if task.completed {
                self.s(p.muted).add_modifier(Modifier::CROSSED_OUT)
            } else if active || is_selected {
                self.b(p.fg)
            } else {
                self.s(p.fg)
            };
            if is_selected && !task.completed {
                name_style = name_style.add_modifier(Modifier::BOLD);
            }
            let mut spans = vec![
                Span::styled(
                    if is_selected { self.g.select } else { " " },
                    self.s(p.accent),
                ),
                Span::raw(" "),
                Span::styled(self.pad(glyph, 2), glyph_style),
                Span::styled(self.pad(&task.name, name_w), name_style),
            ];
            if show_subject {
                let subject = task.subject();
                spans.push(Span::styled(
                    self.pad(&subject, subject_w.saturating_sub(2)),
                    self.s(if task.source.is_some() {
                        self.subject_color(&subject)
                    } else {
                        p.faint
                    }),
                ));
                spans.push(Span::raw("  "));
            }
            if show_due {
                match task.due {
                    Some(due) => {
                        let (label, color) = due_label(&p, due, today, task.completed);
                        let late = !task.completed && due <= today;
                        spans.push(Span::styled(
                            self.pad(&label, due_w),
                            if late { self.b(color) } else { self.s(color) },
                        ));
                    }
                    None => spans.push(Span::raw(" ".repeat(due_w))),
                }
            }
            let progress: Vec<Span<'static>> = match task.target_pomodoros {
                Some(target) => {
                    let text = format!("{count}/{target}");
                    let mut cells = vec![Span::styled(
                        format!("{text:<6}"),
                        self.s(if count >= target { p.success } else { p.fg }),
                    )];
                    cells.extend(self.progress_spans(
                        ratio_u64(u64::from(count), u64::from(target)),
                        7,
                        p.success,
                    ));
                    cells.push(Span::raw("  "));
                    cells
                }
                None => vec![Span::styled(self.pad(&count.to_string(), progress_w), self.s(p.fg))],
            };
            spans.extend(progress);
            if show_focus {
                spans.push(Span::styled(
                    self.pad(&format_focus(focus), focus_w),
                    self.s(p.muted),
                ));
            }
            if show_state {
                let (label, color) = if task.completed {
                    ("done", p.success)
                } else if active {
                    ("active", p.accent)
                } else {
                    ("open", p.faint)
                };
                spans.push(Span::styled(self.pad(label, state_w), self.s(color)));
            }
            if is_selected {
                f.buffer_mut().set_style(rect, Style::default().bg(p.select));
            }
            f.render_widget(Paragraph::new(Line::from(spans)), rect);
            hits.add(HitTarget::Row(index), rect);
        }
    }

    fn task_detail(&self, f: &mut Frame, area: Rect) {
        let v = self.v;
        let p = self.p;
        let inner = self.card(f, area, None, "Task details", None, None);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let Some(task) = v.tasks.get(v.selected) else {
            self.empty_state(
                f,
                inner,
                "Nothing selected",
                Line::from(Span::styled(
                    "Select a task to see its focus summary.",
                    self.s(p.muted),
                )),
            );
            return;
        };
        let width = inner.width as usize;
        let (count, focus) = task_stats(v.history, &task.name);
        let target = task.target_pomodoros;
        let active = v.status.task.as_deref() == Some(task.name.as_str());
        let mut lines: Vec<Line> = wrap(&task.name, width)
            .into_iter()
            .take(3)
            .map(|line| Line::from(Span::styled(line, self.b(p.accent))))
            .collect();
        let (state, color) = if task.completed {
            (format!("{} Completed", v.icons.check), p.success)
        } else if active {
            (format!("{} Active task", v.icons.dot), p.accent)
        } else {
            (format!("{} Open", v.icons.dot_empty), p.muted)
        };
        lines.push(Line::from(Span::styled(state, self.s(color))));
        lines.push(Line::default());
        let key_w = 12;
        lines.push(self.kv(
            "Created",
            vec![Span::styled(
                task.created_at
                    .with_timezone(&Local)
                    .format("%Y-%m-%d")
                    .to_string(),
                self.s(p.fg),
            )],
            key_w,
        ));
        lines.push(self.kv(
            "Pomodoros",
            vec![Span::styled(
                target
                    .map(|target| format!("{count} / {target}"))
                    .unwrap_or_else(|| count.to_string()),
                self.b(p.success),
            )],
            key_w,
        ));
        lines.push(self.kv(
            "Focus time",
            vec![Span::styled(format_focus(focus), self.b(p.accent))],
            key_w,
        ));
        let subject = task.subject();
        lines.push(self.kv(
            "Subject",
            vec![Span::styled(
                self.fit(&subject, width.saturating_sub(key_w)),
                if task.source.is_some() {
                    self.b(self.subject_color(&subject))
                } else {
                    self.s(p.muted)
                },
            )],
            key_w,
        ));
        if let Some(due) = task.due {
            let (label, color) = due_label(&p, due, self.today(), task.completed);
            lines.push(self.kv(
                "Due",
                vec![
                    Span::styled(due.format("%a %-d %b").to_string(), self.s(p.fg)),
                    Span::styled(format!("  {label}"), self.s(color)),
                ],
                key_w,
            ));
        }
        lines.push(Line::default());
        if let Some(target) = target {
            let ratio = ratio_u64(u64::from(count), u64::from(target));
            let mut spans =
                self.progress_spans(ratio, inner.width.saturating_sub(6), p.success);
            spans.push(Span::styled(
                format!("{:>5.0}%", ratio * 100.0),
                self.s(p.muted),
            ));
            lines.push(Line::from(spans));
        } else {
            lines.push(Line::from(vec![
                Span::styled("No target ", self.s(p.muted)),
                Span::styled(format!("{} ", self.g.sep), self.s(p.faint)),
                Span::styled(self.key(&extra(v, "task_target", "g")), self.b(p.accent)),
                Span::styled(" set one", self.s(p.muted)),
            ]));
        }
        let footer_h = u16::from(inner.height >= 12);
        let content = Rect::new(inner.x, inner.y, inner.width, inner.height - footer_h);
        f.render_widget(Paragraph::new(Text::from(lines)), content);
        if footer_h > 0 {
            let hints = vec![
                hint(extra(v, "select", "enter"), "select"),
                hint(extra(v, "task_complete", "x"), "complete"),
                hint(extra(v, "task_target", "g"), "target"),
            ];
            f.render_widget(
                Paragraph::new(self.chips(&hints, width)),
                row_at(inner, inner.height - 1),
            );
        }
    }

    // -- history -----------------------------------------------------------------

    fn history_entries(&self) -> Vec<&'a SessionRecord> {
        self.v.visible_history.iter().rev().collect()
    }

    fn history(&self, f: &mut Frame, area: Rect) -> HitAreas {
        let mut hits = HitAreas::default();
        let v = self.v;
        let hints = vec![
            hint("esc", "back"),
            hint("enter", "details"),
            hint(extra(v, "history_filter", "f"), "filter"),
            hint(extra(v, "history_delete", "d"), "delete"),
            hint("pgup/pgdn", "page"),
            hint(&v.config.keybindings.quit, "quit"),
        ];
        let body = self.frame(f, area, &mut hits, &hints);
        if body.width >= 112 {
            let columns = Layout::horizontal([
                Constraint::Min(60),
                Constraint::Length(1),
                Constraint::Length(42),
            ])
            .split(body);
            self.history_table(f, columns[0], &mut hits);
            self.record_panel(f, columns[2]);
        } else {
            self.history_table(f, body, &mut hits);
        }
        if v.history_detail {
            self.history_popup(f, area);
            return HitAreas::default();
        }
        hits
    }

    fn history_filters(&self) -> Span<'static> {
        let v = self.v;
        let mut parts = Vec::new();
        if let Some(date) = v.history_date {
            parts.push(format!("date={date}"));
        }
        if let Some(session) = v.history_session {
            parts.push(format!("session={}", session_key(session)));
        }
        if let Some(task) = v.history_task {
            parts.push(format!("task={task}"));
        }
        if parts.is_empty() {
            Span::styled("none", self.s(self.p.faint))
        } else {
            Span::styled(
                parts.join(&format!(" {} ", self.g.sep)),
                self.b(self.p.accent),
            )
        }
    }

    fn history_table(&self, f: &mut Frame, area: Rect, hits: &mut HitAreas) {
        let v = self.v;
        let p = self.p;
        let entries = self.history_entries();
        let total = entries.len();
        let position = if total == 0 {
            0
        } else {
            v.selected.min(total - 1) + 1
        };
        let inner = self.card(
            f,
            area,
            Some(v.icons.history),
            "History",
            Some(format!("{position} of {total} sessions")),
            None,
        );
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let mut y = 0;
        if inner.height >= 5 {
            f.render_widget(
                Paragraph::new(self.toolbar(vec![("filters", self.history_filters())])),
                row_at(inner, 0),
            );
            y = if inner.height >= 9 { 2 } else { 1 };
        }
        let table = Rect::new(inner.x, inner.y + y, inner.width, inner.height - y);
        if total == 0 {
            let detail = Line::from(Span::styled(
                "Completed, skipped, and interrupted sessions appear here.",
                self.s(p.muted),
            ));
            self.empty_state(f, table, "No sessions recorded yet", detail);
            return;
        }
        if table.height == 0 {
            return;
        }
        let width = table.width as usize;
        let wide = width >= 72;
        let (when_w, session_w, duration_w, outcome_w) = (13, 15, 15, 15);
        let tail_w = if wide {
            width.saturating_sub(2 + when_w + session_w + duration_w + outcome_w)
        } else {
            width.saturating_sub(2 + when_w + session_w)
        };
        let header_style = self.b(p.muted);
        let mut header = vec![
            Span::raw("  "),
            Span::styled(self.pad("WHEN", when_w), header_style),
            Span::styled(self.pad("SESSION", session_w), header_style),
        ];
        if wide {
            header.push(Span::styled(self.pad("ACTUAL/CONFIG", duration_w), header_style));
            header.push(Span::styled(self.pad("OUTCOME", outcome_w), header_style));
            header.push(Span::styled(self.pad("TASK", tail_w), header_style));
        } else {
            header.push(Span::styled(self.pad("DURATION", tail_w), header_style));
        }
        f.render_widget(Paragraph::new(Line::from(header)), row_at(table, 0));
        let visible_rows = table.height.saturating_sub(1) as usize;
        let selected = v.selected.min(total - 1);
        let offset = selected.saturating_sub(visible_rows.saturating_sub(1));
        for row in 0..visible_rows {
            let index = offset + row;
            let Some(record) = entries.get(index) else {
                break;
            };
            let rect = row_at(table, 1 + row as u16);
            let is_selected = index == selected;
            let when = record
                .ended_at
                .with_timezone(&Local)
                .format("%m-%d %H:%M")
                .to_string();
            let duration = format!(
                "{} / {}",
                format_duration(record.actual_duration_seconds),
                format_duration(record.configured_duration_seconds)
            );
            let session = format!(
                "{} {}",
                self.session_icon(record.session),
                record.session.label()
            );
            let mut spans = vec![
                Span::styled(
                    if is_selected { self.g.select } else { " " },
                    self.s(p.accent),
                ),
                Span::raw(" "),
                Span::styled(
                    self.pad(&when, when_w),
                    self.s(if is_selected { p.fg } else { p.muted }),
                ),
                Span::styled(
                    self.pad(&session, session_w),
                    self.s(self.session_color(record.session)),
                ),
            ];
            if wide {
                spans.push(Span::styled(self.pad(&duration, duration_w), self.s(p.fg)));
                let outcome = format!("{} {}", v.icons.dot, outcome_label(record.outcome));
                spans.push(Span::styled(
                    self.pad(&outcome, outcome_w),
                    self.s(self.outcome_color(record.outcome)),
                ));
                let (task, style) = match record.task.as_deref() {
                    Some(task) => (task, self.s(p.fg)),
                    None => ("no task", self.s(p.faint)),
                };
                spans.push(Span::styled(self.pad(task, tail_w), style));
            } else {
                spans.push(Span::styled(self.pad(&duration, tail_w), self.s(p.fg)));
            }
            if is_selected {
                f.buffer_mut().set_style(rect, Style::default().bg(p.select));
            }
            f.render_widget(Paragraph::new(Line::from(spans)), rect);
            hits.add(HitTarget::Row(index), rect);
        }
    }

    fn selected_record(&self) -> Option<&'a SessionRecord> {
        let entries = self.history_entries();
        entries
            .get(self.v.selected.min(entries.len().saturating_sub(1)))
            .copied()
    }

    fn record_panel(&self, f: &mut Frame, area: Rect) {
        let inner = self.card(f, area, None, "Session details", None, None);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let Some(record) = self.selected_record() else {
            self.empty_state(
                f,
                inner,
                "Nothing selected",
                Line::from(Span::styled(
                    "Select a session to inspect it.",
                    self.s(self.p.muted),
                )),
            );
            return;
        };
        let mut lines = self.record_lines(record, inner.width as usize);
        if inner.height as usize > lines.len() + 1 {
            lines.push(Line::default());
            lines.push(Line::from(vec![
                Span::styled(self.key(&extra(self.v, "select", "enter")), self.b(self.p.accent)),
                Span::styled(" open details", self.s(self.p.muted)),
            ]));
        }
        f.render_widget(Paragraph::new(Text::from(lines)), inner);
    }

    fn record_lines(&self, record: &SessionRecord, width: usize) -> Vec<Line<'static>> {
        let p = self.p;
        let key_w = 12;
        let value_w = width.saturating_sub(key_w);
        let timestamp = |value: DateTime<chrono::Utc>| {
            value
                .with_timezone(&Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        };
        let started = record
            .started_at
            .map(timestamp)
            .unwrap_or_else(|| "not started".into());
        let color = self.session_color(record.session);
        let outcome = format!("{} {}", self.v.icons.dot, outcome_label(record.outcome));
        let mut head = vec![
            Span::styled(format!("{} ", self.session_icon(record.session)), self.s(color)),
            Span::styled(record.session.label().to_string(), self.b(color)),
        ];
        let head_w = spans_w(&head);
        let outcome_w = tw(&outcome);
        if head_w + outcome_w + 2 <= width {
            head.push(Span::raw(" ".repeat(width - head_w - outcome_w)));
            head.push(Span::styled(outcome, self.b(self.outcome_color(record.outcome))));
        }
        let ratio = ratio_u64(
            record.actual_duration_seconds,
            record.configured_duration_seconds,
        );
        let task = record.task.as_deref();
        vec![
            Line::from(head),
            Line::default(),
            self.kv(
                "Started",
                vec![Span::styled(self.fit(&started, value_w), self.s(p.fg))],
                key_w,
            ),
            self.kv(
                "Ended",
                vec![Span::styled(
                    self.fit(&timestamp(record.ended_at), value_w),
                    self.s(p.fg),
                )],
                key_w,
            ),
            self.kv(
                "Actual",
                vec![Span::styled(
                    format_short(record.actual_duration_seconds),
                    self.b(p.success),
                )],
                key_w,
            ),
            self.kv(
                "Configured",
                vec![Span::styled(
                    format_short(record.configured_duration_seconds),
                    self.s(p.fg),
                )],
                key_w,
            ),
            self.kv(
                "Completion",
                self.progress_spans(ratio, value_w.clamp(1, 18) as u16, color),
                key_w,
            ),
            self.kv(
                "Outcome",
                vec![Span::styled(
                    outcome_label(record.outcome),
                    self.b(self.outcome_color(record.outcome)),
                )],
                key_w,
            ),
            self.kv(
                "Task",
                vec![Span::styled(
                    self.fit(task.unwrap_or("no task"), value_w),
                    self.s(if task.is_some() { p.fg } else { p.faint }),
                )],
                key_w,
            ),
            self.kv(
                "ID",
                vec![Span::styled(
                    self.fit(&record.session_id.to_string(), value_w),
                    self.s(p.faint),
                )],
                key_w,
            ),
        ]
    }

    fn history_popup(&self, f: &mut Frame, area: Rect) {
        let Some(record) = self.selected_record() else {
            return;
        };
        let popup = centered(area, 64, 16);
        f.render_widget(Clear, popup);
        let inner = self.card(
            f,
            popup,
            Some(self.v.icons.history),
            "Session details",
            None,
            Some(self.p.accent),
        );
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let mut lines = self.record_lines(record, inner.width as usize);
        let hints = vec![hint("enter", "close"), hint("esc", "close")];
        if inner.height as usize > lines.len() + 1 {
            let footer = self.chips(&hints, inner.width as usize);
            let pad = inner.height as usize - lines.len() - 1;
            for _ in 0..pad {
                lines.push(Line::default());
            }
            lines.push(footer);
        }
        f.render_widget(Paragraph::new(Text::from(lines)), inner);
    }

    // -- statistics --------------------------------------------------------------

    fn statistics(&self, f: &mut Frame, area: Rect) -> HitAreas {
        let mut hits = HitAreas::default();
        let v = self.v;
        let keys = &v.config.keybindings;
        let hints = vec![
            hint("esc", "back"),
            hint("tab", "sections"),
            hint(&keys.tasks, "tasks"),
            hint(&keys.history, "history"),
            hint(&keys.settings, "settings"),
            hint(&keys.quit, "quit"),
        ];
        let body = self.frame(f, area, &mut hits, &hints);
        let today = v.now.date_naive();
        let daily = analytics::summarize(v.history, today, today);
        let week = analytics::summarize(v.history, today - chrono::Duration::days(6), today);
        let month = analytics::summarize(v.history, analytics::month_start(), today);
        let streak = analytics::current_streak(v.history);
        let p = self.p;
        if body.width >= 68 {
            let cards_h = if body.height >= 26 { 6 } else { 5 };
            let show_spark = body.height >= 30;
            let mut constraints = vec![Constraint::Length(cards_h), Constraint::Min(8)];
            if show_spark {
                constraints.push(Constraint::Length(6));
            }
            let sections = Layout::vertical(constraints).split(body);
            let cards = Layout::horizontal([Constraint::Ratio(1, 4); 4])
                .spacing(1)
                .split(sections[0]);
            let goals = &v.config.goals;
            self.stat_card(
                f,
                cards[0],
                "POMODOROS",
                vec![
                    Span::styled(daily.pomodoros.to_string(), self.b(p.success)),
                    Span::styled(format!(" / {}", goals.daily_pomodoros), self.s(p.muted)),
                ],
                "today",
                p.success,
                Some(ratio_u64(
                    u64::from(daily.pomodoros),
                    u64::from(goals.daily_pomodoros),
                )),
            );
            self.stat_card(
                f,
                cards[1],
                "FOCUS",
                vec![
                    Span::styled(format!("{}m", daily.focus_seconds / 60), self.b(p.accent)),
                    Span::styled(format!(" / {}m", goals.daily_focus_minutes), self.s(p.muted)),
                ],
                "today",
                p.accent,
                Some(ratio_u64(
                    daily.focus_seconds / 60,
                    u64::from(goals.daily_focus_minutes),
                )),
            );
            self.stat_card(
                f,
                cards[2],
                "STREAK",
                vec![
                    Span::styled(format!("{} ", v.icons.streak), self.s(p.warning)),
                    Span::styled(streak.to_string(), self.b(p.warning)),
                    Span::styled(
                        if streak == 1 { " day" } else { " days" },
                        self.s(p.muted),
                    ),
                ],
                "current",
                p.warning,
                None,
            );
            self.stat_card(
                f,
                cards[3],
                "WEEK",
                vec![
                    Span::styled(week.pomodoros.to_string(), self.b(p.success)),
                    Span::styled(format!(" / {}", goals.weekly_pomodoros), self.s(p.muted)),
                ],
                "last 7 days",
                p.success,
                Some(ratio_u64(
                    u64::from(week.pomodoros),
                    u64::from(goals.weekly_pomodoros),
                )),
            );
            let middle = sections[1];
            if middle.width >= 110 {
                let columns = Layout::horizontal([Constraint::Ratio(1, 2); 2])
                    .spacing(1)
                    .split(middle);
                self.week_chart(f, columns[0], &week);
                self.breakdowns(f, columns[1]);
            } else {
                let rows = Layout::vertical([Constraint::Min(9), Constraint::Min(6)]).split(middle);
                self.week_chart(f, rows[0], &week);
                self.breakdowns(f, rows[1]);
            }
            if show_spark {
                self.spark_panel(f, sections[2], today, &month);
            }
        } else {
            let overview_h = if body.height >= 18 { 7 } else { 6 };
            let sections =
                Layout::vertical([Constraint::Length(overview_h), Constraint::Min(0)]).split(body);
            self.overview(f, sections[0], &daily, &week, &month, streak);
            if sections[1].height >= 8 {
                let rows =
                    Layout::vertical([Constraint::Min(8), Constraint::Min(5)]).split(sections[1]);
                self.week_chart(f, rows[0], &week);
                self.breakdowns(f, rows[1]);
            } else {
                self.week_chart(f, sections[1], &week);
            }
        }
        hits
    }

    #[allow(clippy::too_many_arguments)]
    fn stat_card(
        &self,
        f: &mut Frame,
        area: Rect,
        label: &str,
        value: Vec<Span<'static>>,
        subtitle: &str,
        color: Color,
        ratio: Option<f64>,
    ) {
        let inner = self.card(f, area, None, "", None, None);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let p = self.p;
        let mut lines = vec![Line::from(Span::styled(label.to_string(), self.b(p.muted)))];
        if inner.height >= 4 {
            lines.push(Line::from(value));
            lines.push(Line::from(Span::styled(subtitle.to_string(), self.s(p.faint))));
        } else {
            let mut spans = value;
            spans.push(Span::styled(format!("  {subtitle}"), self.s(p.faint)));
            lines.push(Line::from(spans));
        }
        if let Some(ratio) = ratio
            && inner.height as usize > lines.len()
        {
            lines.push(Line::from(self.progress_spans(ratio, inner.width, color)));
        }
        f.render_widget(Paragraph::new(Text::from(lines)), inner);
    }

    fn week_chart(&self, f: &mut Frame, area: Rect, week: &analytics::Summary) {
        let v = self.v;
        let p = self.p;
        let inner = self.card(
            f,
            area,
            Some(v.icons.statistics),
            "Last 7 days",
            Some("focus minutes".into()),
            None,
        );
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let today = v.now.date_naive();
        let start = today - chrono::Duration::days(6);
        let width = inner.width as usize;
        let summary = [
            format!(
                "Total {} Pomodoros  {}  {} focus  {}  avg {:.1}/day",
                week.pomodoros,
                self.g.sep,
                format_focus(week.focus_seconds),
                self.g.sep,
                analytics::average_daily_pomodoros(v.history, start, today),
            ),
            format!(
                "avg session {}m  {}  {} short / {} long breaks",
                analytics::average_focus_duration_seconds(v.history, start, today) / 60,
                self.g.sep,
                week.short_breaks,
                week.long_breaks
            ),
        ];
        let summary_h = if inner.height >= 8 { 2 } else { u16::from(inner.height >= 5) };
        let chart_h = inner.height - summary_h - u16::from(summary_h > 0 && inner.height >= 9);
        self.column_chart(
            f,
            Rect::new(inner.x, inner.y, inner.width, chart_h),
            &self.week_columns(),
        );
        for (index, text) in summary.iter().take(summary_h as usize).enumerate() {
            f.render_widget(
                Paragraph::new(Span::styled(self.fit(text, width), self.s(p.muted))),
                row_at(inner, inner.height - summary_h + index as u16),
            );
        }
    }

    /// Focus totals per subject from completed work sessions. Sessions whose task is gone or
    /// was created in Pomotui count toward "Other"; sessions without a task are left out.
    fn subject_breakdown(&self) -> Vec<(String, u32, u64)> {
        let mut totals: Vec<(String, u32, u64)> = Vec::new();
        for record in self.v.history.iter().filter(|record| {
            record.session == SessionKind::Work && record.outcome == SessionOutcome::Completed
        }) {
            let Some(task) = &record.task else {
                continue;
            };
            let subject = self
                .note_subject(task)
                .unwrap_or_else(|| pomotui::storage::OTHER_SUBJECT.to_string());
            match totals.iter_mut().find(|entry| entry.0 == subject) {
                Some(entry) => {
                    entry.1 += 1;
                    entry.2 += record.actual_duration_seconds;
                }
                None => totals.push((subject, 1, record.actual_duration_seconds)),
            }
        }
        totals.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
        totals
    }

    /// Focus by subject above focus by task when notes provide subjects; otherwise only tasks.
    fn breakdowns(&self, f: &mut Frame, area: Rect) {
        let subjects = self.subject_breakdown();
        if !self.has_note_subjects() || subjects.is_empty() {
            self.task_breakdown_card(f, area);
            return;
        }
        let wanted = subjects.len() as u16 + 2;
        if area.height < wanted + 6 {
            self.breakdown_card(f, area, "Focus by subject", &subjects, true);
            return;
        }
        let rows = Layout::vertical([Constraint::Length(wanted.min(area.height / 2)), Constraint::Min(0)])
            .split(area);
        self.breakdown_card(f, rows[0], "Focus by subject", &subjects, true);
        self.task_breakdown_card(f, rows[1]);
    }

    fn task_breakdown_card(&self, f: &mut Frame, area: Rect) {
        let v = self.v;
        let p = self.p;
        let inner = self.card(f, area, Some(v.icons.tasks), "Focus by task", None, None);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let today = v.now.date_naive();
        let month = analytics::summarize(v.history, analytics::month_start(), today);
        let width = inner.width as usize;
        let month_line = Line::from(Span::styled(
            self.fit(
                &format!(
                    "Month: {} Pomodoros  {}  {} focus  {}  avg {:.1}/day",
                    month.pomodoros,
                    self.g.sep,
                    format_focus(month.focus_seconds),
                    self.g.sep,
                    analytics::average_daily_pomodoros(
                        v.history,
                        analytics::month_start(),
                        today
                    )
                ),
                width,
            ),
            self.s(p.muted),
        ));
        let values = task_breakdown(v.history);
        if values.is_empty() {
            let lines = vec![
                Line::from(Span::styled("No task focus recorded yet.", self.s(p.fg))),
                Line::from(Span::styled(
                    "Associate sessions with a task to see the breakdown.",
                    self.s(p.muted),
                )),
                Line::default(),
                month_line,
            ];
            f.render_widget(Paragraph::new(Text::from(lines)), inner);
            return;
        }
        let reserve = if inner.height >= 3 { 2 } else { 0 };
        let rows = (inner.height as usize).saturating_sub(reserve);
        let mut lines = self.bar_rows(&values, inner.width, rows);
        if reserve > 0 {
            while lines.len() + 1 < inner.height as usize {
                lines.push(Line::default());
            }
            lines.push(month_line);
        }
        f.render_widget(Paragraph::new(Text::from(lines)), inner);
    }

    fn breakdown_card(
        &self,
        f: &mut Frame,
        area: Rect,
        title: &str,
        values: &[(String, u32, u64)],
        by_subject: bool,
    ) {
        let inner = self.card(f, area, Some(self.v.icons.tasks), title, None, None);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let lines = if by_subject {
            self.bar_rows_colored(values, inner.width, inner.height as usize, |name| {
                Some(self.subject_color(name))
            })
        } else {
            self.bar_rows(values, inner.width, inner.height as usize)
        };
        f.render_widget(Paragraph::new(Text::from(lines)), inner);
    }

    /// One row per entry: name, a bar relative to the largest value, focus time and count.
    fn bar_rows(&self, values: &[(String, u32, u64)], width: u16, rows: usize) -> Vec<Line<'static>> {
        self.bar_rows_colored(values, width, rows, |_| None)
    }

    fn bar_rows_colored(
        &self,
        values: &[(String, u32, u64)],
        width: u16,
        rows: usize,
        color_of: impl Fn(&str) -> Option<Color>,
    ) -> Vec<Line<'static>> {
        let p = self.p;
        let width = width as usize;
        let max = values.iter().map(|value| value.2).max().unwrap_or(1).max(1);
        let name_w = (width / 3).clamp(8, 22);
        let stats_w = 14;
        let bar_w = width.saturating_sub(name_w + stats_w + 2).max(3) as u16;
        let mut lines = Vec::new();
        for (index, (name, count, focus)) in values.iter().take(rows).enumerate() {
            let color = color_of(name)
                .unwrap_or(if index == 0 { p.accent } else { p.soft(p.accent) });
            let mut spans = vec![Span::styled(self.pad(name, name_w), self.s(p.fg)), Span::raw("  ")];
            spans.extend(self.progress_spans(ratio_u64(*focus, max), bar_w, color));
            spans.push(Span::styled(
                format!(" {:>6} ", format_focus(*focus)),
                self.s(p.fg),
            ));
            spans.push(Span::styled(format!("{count:>3}P"), self.s(p.muted)));
            lines.push(Line::from(spans));
        }
        lines
    }

    fn spark_panel(&self, f: &mut Frame, area: Rect, today: NaiveDate, month: &analytics::Summary) {
        let v = self.v;
        let p = self.p;
        let inner = self.card(
            f,
            area,
            Some(v.icons.streak),
            "Last 30 days",
            Some("focus rhythm".into()),
            None,
        );
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let values: Vec<u64> = (0..30)
            .rev()
            .map(|offset| {
                let day = today - chrono::Duration::days(offset);
                analytics::summarize(v.history, day, day).focus_seconds / 60
            })
            .collect();
        let max = values.iter().copied().max().unwrap_or(0).max(1);
        let cell = if inner.width >= 60 { 2 } else { 1 };
        let mut spark = Vec::new();
        for (index, value) in values.iter().enumerate() {
            let level = ((value * 8).div_ceil(max)).min(8) as usize;
            let (character, color) = if level == 0 {
                (self.g.baseline, p.faint)
            } else if index == values.len() - 1 {
                (self.g.spark[level], p.accent)
            } else {
                (self.g.spark[level], p.soft(p.accent))
            };
            spark.push(Span::styled(
                character.to_string().repeat(cell),
                self.s(color),
            ));
        }
        let spark_w = (30 * cell) as usize;
        let left = "30 days ago";
        let right = "today";
        let axis = if spark_w >= tw(left) + tw(right) + 2 {
            format!(
                "{left}{}{right}",
                " ".repeat(spark_w - tw(left) - tw(right))
            )
        } else {
            format!("{left} {} {right}", self.g.arrow)
        };
        let lines = vec![
            Line::from(spark),
            Line::from(Span::styled(axis, self.s(p.faint))),
            Line::from(Span::styled(
                self.fit(
                    &format!(
                        "month: {} Pomodoros  {}  {} focus  {}  avg {:.1}/day",
                        month.pomodoros,
                        self.g.sep,
                        format_focus(month.focus_seconds),
                        self.g.sep,
                        analytics::average_daily_pomodoros(
                            v.history,
                            analytics::month_start(),
                            today
                        )
                    ),
                    inner.width as usize,
                ),
                self.s(p.muted),
            )),
        ];
        f.render_widget(Paragraph::new(Text::from(lines)), inner);
    }

    fn overview(
        &self,
        f: &mut Frame,
        area: Rect,
        daily: &analytics::Summary,
        week: &analytics::Summary,
        month: &analytics::Summary,
        streak: u32,
    ) {
        let v = self.v;
        let p = self.p;
        let inner = self.card(f, area, Some(v.icons.statistics), "Overview", None, None);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let today = v.now.date_naive();
        let sep = format!("  {}  ", self.g.sep);
        let row = |icon: &str, label: &str, value: String, color: Color, rest: String| {
            Line::from(vec![
                Span::styled(format!("{icon} "), self.s(color)),
                Span::styled(self.pad(label, 8), self.s(p.muted)),
                Span::styled(value, self.b(color)),
                Span::styled(rest, self.s(p.muted)),
            ])
        };
        let lines = vec![
            row(
                v.icons.work,
                "Today",
                format!("{} / {}", daily.pomodoros, v.config.goals.daily_pomodoros),
                p.success,
                format!(
                    "{sep}{}m / {}m focus",
                    daily.focus_seconds / 60,
                    v.config.goals.daily_focus_minutes
                ),
            ),
            row(
                v.icons.history,
                "Week",
                format!("{} / {}", week.pomodoros, v.config.goals.weekly_pomodoros),
                p.accent,
                format!("{sep}{} focus", format_focus(week.focus_seconds)),
            ),
            row(
                v.icons.statistics,
                "Month",
                format!("{} Pomodoros", month.pomodoros),
                p.warning,
                format!(
                    "{sep}{} focus{sep}{:.1} / day",
                    format_focus(month.focus_seconds),
                    analytics::average_daily_pomodoros(
                        v.history,
                        analytics::month_start(),
                        today
                    )
                ),
            ),
            row(
                v.icons.streak,
                "Streak",
                format!("{streak} days"),
                p.warning,
                format!(
                    "{sep}avg session {}m",
                    analytics::average_focus_duration_seconds(
                        v.history,
                        analytics::month_start(),
                        today
                    ) / 60
                ),
            ),
        ];
        f.render_widget(Paragraph::new(Text::from(lines)), inner);
    }

    // -- settings ----------------------------------------------------------------

    fn section_line(&self, title: &str, width: u16) -> Line<'static> {
        let used = tw(title) + 1;
        Line::from(vec![
            Span::styled(title.to_string(), self.b(self.p.accent)),
            Span::raw(" "),
            Span::styled(
                self.g.rule.repeat((width as usize).saturating_sub(used)),
                self.s(self.p.line),
            ),
        ])
    }

    fn setting_line(&self, id: SettingId, selected: bool, width: u16) -> Line<'static> {
        let v = self.v;
        let p = self.p;
        let width = width as usize;
        let kind = id.kind();
        let value = setting_value(v.config, id);
        let label_max = (width / 2).max(8);
        let label = self.fit(id.label(), label_max);
        let lead_w = 2 + tw(&label);
        let swatch = id == SettingId::Theme && width >= 48;
        let swatch_w = if swatch { 5 * tw(self.g.swatch) + 2 } else { 0 };
        let decor_w = match kind {
            SettingKind::Toggle => tw(v.icons.dot.max(v.icons.dot_empty)) + 1,
            SettingKind::Adjust | SettingKind::Cycle if selected => {
                tw(self.g.chevron_left) + tw(self.g.chevron_right) + 2
            }
            SettingKind::Action => tw(v.icons.play) + 1,
            _ => 0,
        } + swatch_w;
        let value_max = width.saturating_sub(lead_w + decor_w + 3).max(4);
        let value = self.fit(&value, value_max);
        let unset = value == "not set" || value == "break fallback";
        let mut value_spans: Vec<Span<'static>> = Vec::new();
        if swatch {
            for color in [p.accent, p.success, p.warning, p.error, p.fg] {
                value_spans.push(Span::styled(self.g.swatch, self.s(color)));
            }
            value_spans.push(Span::raw("  "));
        }
        match kind {
            SettingKind::Toggle => {
                let on = value == "on";
                let (glyph, color) = if on {
                    (v.icons.dot, p.success)
                } else {
                    (v.icons.dot_empty, p.muted)
                };
                value_spans.push(Span::styled(format!("{glyph} {value}"), self.b(color)));
            }
            SettingKind::Adjust | SettingKind::Cycle => {
                if selected {
                    value_spans.push(Span::styled(self.g.chevron_left, self.b(p.accent)));
                    value_spans.push(Span::styled(format!(" {value} "), self.b(p.fg)));
                    value_spans.push(Span::styled(self.g.chevron_right, self.b(p.accent)));
                } else {
                    value_spans.push(Span::styled(value, self.s(p.accent)));
                }
            }
            SettingKind::Edit => {
                value_spans.push(Span::styled(
                    value,
                    if unset {
                        self.s(p.faint)
                    } else if selected {
                        self.b(p.fg)
                    } else {
                        self.s(p.fg)
                    },
                ));
            }
            SettingKind::Action => {
                value_spans.push(Span::styled(
                    format!("{} {value}", v.icons.play),
                    self.s(if selected { p.accent } else { p.muted }),
                ));
            }
        }
        let mut spans = vec![
            Span::styled(
                if selected { self.g.select } else { " " },
                self.s(p.accent),
            ),
            Span::raw(" "),
            Span::styled(
                label,
                if selected { self.b(p.fg) } else { self.s(p.fg) },
            ),
        ];
        let gap = width.saturating_sub(lead_w + spans_w(&value_spans) + 1);
        spans.push(Span::raw(" ".repeat(gap)));
        spans.extend(value_spans);
        spans.push(Span::raw(" "));
        if selected {
            for span in &mut spans {
                span.style = span.style.bg(p.select);
            }
        }
        Line::from(spans)
    }

    fn settings_layout(&self, width: u16) -> (Vec<Line<'static>>, usize, Vec<(usize, usize)>) {
        let mut lines = Vec::new();
        let mut rows = Vec::new();
        let mut selected_line = 0;
        let mut setting_index = 0;
        for entry in SETTINGS_ENTRIES {
            match entry {
                SettingEntry::Section(title) => lines.push(self.section_line(title, width)),
                SettingEntry::Blank => lines.push(Line::default()),
                SettingEntry::Note(text) => lines.push(Line::from(Span::styled(
                    format!("  {text}"),
                    self.s(self.p.muted),
                ))),
                SettingEntry::ConfigPath => lines.push(Line::from(vec![
                    Span::styled("  Config  ", self.s(self.p.muted)),
                    Span::styled(
                        self.fit(
                            &pomotui::storage::config_dir()
                                .join("config.toml")
                                .display()
                                .to_string(),
                            (width as usize).saturating_sub(10),
                        ),
                        self.s(self.p.fg),
                    ),
                ])),
                SettingEntry::Setting(id) => {
                    let selected = setting_index == self.v.selected;
                    if selected {
                        selected_line = lines.len();
                    }
                    rows.push((lines.len(), setting_index));
                    lines.push(self.setting_line(*id, selected, width));
                    setting_index += 1;
                }
            }
        }
        (lines, selected_line, rows)
    }

    fn settings(&self, f: &mut Frame, area: Rect) -> HitAreas {
        let mut hits = HitAreas::default();
        let v = self.v;
        let back = extra(v, "nav_back", "esc");
        let up = extra(v, "move_up", "up");
        let down = extra(v, "move_down", "down");
        let move_hint = if up == "up" && down == "down" {
            "up/down".to_string()
        } else {
            format!("{}/{}", self.key(&up), self.key(&down))
        };
        let hints = vec![
            hint(back, "back"),
            hint(move_hint, "select"),
            hint("left/right", "change"),
            hint(extra(v, "select", "enter"), "toggle/edit"),
            hint(&v.config.keybindings.quit, "quit"),
        ];
        let body = self.frame(f, area, &mut hits, &hints);
        let card = center_width(body, 100);
        let count = setting_count();
        let inner = self.card(
            f,
            card,
            Some(v.icons.settings),
            "Preferences",
            Some(format!("{} of {count}", v.selected.min(count.saturating_sub(1)) + 1)),
            None,
        );
        if inner.width == 0 || inner.height == 0 {
            return hits;
        }
        let show_bar = inner.height >= 8;
        let list = Rect::new(
            inner.x,
            inner.y,
            inner.width,
            inner.height - if show_bar { 2 } else { 0 },
        );
        let (lines, selected_line, setting_rows) = self.settings_layout(list.width);
        let max_scroll = lines.len().saturating_sub(list.height as usize);
        let lead = (list.height as usize).saturating_sub(1) / 3;
        let scroll = selected_line.saturating_sub(lead).min(max_scroll);
        for (line, index) in setting_rows {
            if line >= scroll && line < scroll + list.height as usize {
                hits.add(
                    HitTarget::Row(index),
                    Rect::new(list.x, list.y + (line - scroll) as u16, list.width, 1),
                );
            }
        }
        f.render_widget(
            Paragraph::new(Text::from(lines)).scroll((scroll as u16, 0)),
            list,
        );
        if show_bar && let Some(id) = setting_at(v.selected) {
            f.render_widget(
                Paragraph::new(self.rule(inner.width)),
                row_at(inner, inner.height - 2),
            );
            let (key, action) = id.kind().action();
            let mut spans = self.chip(key, action);
            spans.push(Span::styled(format!("   {}   ", self.g.sep), self.s(self.p.faint)));
            let used = spans_w(&spans);
            spans.push(Span::styled(
                self.fit(id.description(), (inner.width as usize).saturating_sub(used)),
                self.s(self.p.fg),
            ));
            f.render_widget(Paragraph::new(Line::from(spans)), row_at(inner, inner.height - 1));
        }
        hits
    }

    // -- help --------------------------------------------------------------------

    fn help(&self, f: &mut Frame, area: Rect) -> HitAreas {
        let mut hits = HitAreas::default();
        let hints = vec![
            hint("esc", "back"),
            hint("tab", "sections"),
            hint("up/down", "scroll"),
            hint(&self.v.config.keybindings.quit, "quit"),
        ];
        let body = self.frame(f, area, &mut hits, &hints);
        let card = center_width(body, 120);
        let inner = self.card(
            f,
            card,
            Some(self.v.icons.help),
            "Keyboard shortcuts",
            None,
            None,
        );
        if inner.width == 0 || inner.height == 0 {
            return hits;
        }
        let lines = self.help_lines();
        if inner.width >= 96 && inner.height >= 14 {
            let middle = lines.len() / 2;
            let split = (0..lines.len())
                .filter(|index| lines[*index].spans.is_empty())
                .min_by_key(|index| index.abs_diff(middle))
                .unwrap_or(lines.len().div_ceil(2));
            let left = &lines[..split];
            let right = if lines.get(split).is_some_and(|line| line.spans.is_empty()) {
                &lines[split + 1..]
            } else {
                &lines[split..]
            };
            let columns = Layout::horizontal([
                Constraint::Ratio(1, 2),
                Constraint::Length(3),
                Constraint::Ratio(1, 2),
            ])
            .split(inner);
            let height = visual_height(left, columns[0].width)
                .max(visual_height(right, columns[2].width));
            let max_scroll = height.saturating_sub(inner.height as usize) as u16;
            hits.scroll_limit = Some(max_scroll);
            let scroll = self.v.scroll.min(max_scroll);
            f.render_widget(
                Paragraph::new(Text::from(left.to_vec())).scroll((scroll, 0)),
                columns[0],
            );
            f.render_widget(
                Paragraph::new(Text::from(right.to_vec())).scroll((scroll, 0)),
                columns[2],
            );
        } else {
            let max_scroll =
                visual_height(&lines, inner.width).saturating_sub(inner.height as usize) as u16;
            hits.scroll_limit = Some(max_scroll);
            let scroll = self.v.scroll.min(max_scroll);
            f.render_widget(
                Paragraph::new(Text::from(lines))
                    .wrap(ratatui::widgets::Wrap { trim: false })
                    .scroll((scroll, 0)),
                inner,
            );
        }
        hits
    }

    fn help_key(&self, key: &str, description: &str) -> Line<'static> {
        Line::from(vec![
            Span::raw("  "),
            Span::styled(self.pad(&self.key(key), 12), self.b(self.p.accent)),
            Span::styled(description.to_string(), self.s(self.p.fg)),
        ])
    }

    fn help_section(&self, title: &str) -> Line<'static> {
        Line::from(Span::styled(title.to_string(), self.b(self.p.warning)))
    }

    fn help_lines(&self) -> Vec<Line<'static>> {
        let v = self.v;
        let keys = &v.config.keybindings;
        vec![
            self.help_section("TIMER"),
            self.help_key(&keys.toggle, "Start, pause, resume, or restart"),
            self.help_key(&keys.reset, "Reset the current session"),
            self.help_key(&keys.skip, "Skip the current session"),
            self.help_key(&keys.next, "Advance to the next session"),
            self.help_key(&keys.work, "Select a work session"),
            self.help_key(&keys.short_break, "Select a short break"),
            self.help_key(&keys.long_break, "Select a long break"),
            Line::default(),
            self.help_section("NAVIGATION"),
            self.help_key("esc", "Back, close details, or leave zen"),
            self.help_key(&extra(v, "nav_next", "tab"), "Next section"),
            self.help_key(&extra(v, "nav_previous", "backtab"), "Previous section"),
            self.help_key(&keys.tasks, "Task manager"),
            self.help_key(&keys.history, "Session history"),
            self.help_key(&keys.statistics, "Statistics dashboard"),
            self.help_key(&keys.settings, "Settings"),
            self.help_key(&keys.help, "This help screen"),
            self.help_key(&keys.quit, "Quit this TUI (a daemon keeps running)"),
            self.help_key(&extra(v, "zen", "f"), "Focus (zen) mode on the timer"),
            self.help_key(&extra(v, "task_switch", "/"), "Switch task from the timer (type to search)"),
            Line::default(),
            self.help_section("TASKS"),
            self.help_key("up/down", "Move the selection"),
            self.help_key(&extra(v, "select", "enter"), "Select the task for the timer"),
            self.help_key("left/right", "Switch subject folder"),
            self.help_key(&extra(v, "task_add", "a"), "Add a task (to the subject's note)"),
            self.help_key(&extra(v, "task_rename", "r"), "Rename the selected task"),
            self.help_key(&extra(v, "task_delete", "d"), "Delete the selected task (press twice)"),
            self.help_key(&extra(v, "task_complete", "x"), "Complete or reopen the task"),
            self.help_key(&extra(v, "task_target", "g"), "Set a Pomodoro target"),
            self.help_key(&extra(v, "task_filter", "f"), "Filter tasks by name"),
            self.help_key(&extra(v, "task_sort", "o"), "Cycle sort: created, name, progress, due"),
            Line::default(),
            self.help_section("HISTORY"),
            self.help_key("up/down", "Move the selection"),
            self.help_key("pgup/pgdn", "Page through the history"),
            self.help_key(
                &extra(v, "history_filter", "f"),
                "Filter by date, session, or task",
            ),
            self.help_key("enter", "Open session details"),
            self.help_key(
                &extra(v, "history_delete", "d"),
                "Delete the selected session (press twice)",
            ),
            self.help_key(
                &extra(v, "nav_back", "esc"),
                "Close details or return to the timer",
            ),
            Line::default(),
            self.help_section("SETTINGS"),
            self.help_key("up/down", "Select a setting"),
            self.help_key("left/right", "Adjust or cycle the selected value"),
            self.help_key("enter/space", "Toggle, cycle, edit, or test the selection"),
            self.help_key("home/end", "Jump to the first or last setting"),
            self.help_key("click", "Select a setting"),
            Line::default(),
            self.help_section("TEXT INPUT"),
            self.help_key("enter", "Confirm the value"),
            self.help_key("esc", "Cancel without changes"),
            self.help_key("ctrl+u", "Clear to the start of the line"),
            self.help_key("ctrl+w", "Delete the previous word"),
            Line::default(),
            self.help_section("MOUSE"),
            self.help_key("wheel", "Scroll lists; move the settings selection"),
            self.help_key("click", "Click tabs, tasks, history, and settings rows"),
            self.help_key("click", "Click the digits to start or pause"),
            self.help_key("click", "Click a subject to show its tasks"),
            self.help_key("click", "Click Focus, Short break, or Long break to switch"),
        ]
    }
}

fn visual_height(lines: &[Line], width: u16) -> usize {
    let width = width.max(1) as usize;
    lines
        .iter()
        .map(|line| line.width().max(1).div_ceil(width))
        .sum()
}

// ---------------------------------------------------------------------------
// Settings model
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingId {
    WorkMinutes,
    ShortBreakMinutes,
    LongBreakMinutes,
    LongBreakInterval,
    ResetCycleDaily,
    ResetCycle,
    AutoStartBreaks,
    AutoStartWork,
    AutoTransition,
    CountdownWarnings,
    WarningThresholds,
    DailyPomodoros,
    DailyFocusMinutes,
    WeeklyPomodoros,
    Theme,
    IconMode,
    CustomPalette,
    CompactLayout,
    DesktopNotifications,
    Urgency,
    CompletionSound,
    TerminalBell,
    Volume,
    WorkSound,
    BreakSound,
    LongBreakSound,
    TestNotification,
    TestSound,
    IdlePausing,
    IdleThreshold,
    ResumeAfterIdle,
    SessionStartHook,
    WorkCompleteHook,
    BreakCompleteHook,
    NotesSync,
    NotesPath,
    NotesSyncNow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingKind {
    Adjust,
    Toggle,
    Cycle,
    Edit,
    Action,
}

impl SettingKind {
    fn action(self) -> (&'static str, &'static str) {
        match self {
            SettingKind::Adjust => ("left/right", "adjust"),
            SettingKind::Toggle => ("enter", "toggle"),
            SettingKind::Cycle => ("left/right", "cycle"),
            SettingKind::Edit => ("enter", "edit"),
            SettingKind::Action => ("enter", "run"),
        }
    }
}

impl SettingId {
    pub fn label(self) -> &'static str {
        use SettingId::*;
        match self {
            WorkMinutes => "Work session",
            ShortBreakMinutes => "Short break",
            LongBreakMinutes => "Long break",
            LongBreakInterval => "Long-break interval",
            ResetCycleDaily => "Reset cycle each day",
            ResetCycle => "Reset cycle now",
            AutoStartBreaks => "Auto-start breaks",
            AutoStartWork => "Auto-start work",
            AutoTransition => "Automatic transition",
            CountdownWarnings => "Countdown warnings",
            WarningThresholds => "Warning thresholds",
            DailyPomodoros => "Daily Pomodoros",
            DailyFocusMinutes => "Daily focus minutes",
            WeeklyPomodoros => "Weekly Pomodoros",
            Theme => "Theme",
            IconMode => "Icon mode",
            CustomPalette => "Custom palette",
            CompactLayout => "Compact layout",
            DesktopNotifications => "Desktop notifications",
            Urgency => "Urgency",
            CompletionSound => "Completion sound",
            TerminalBell => "Terminal bell",
            Volume => "Volume",
            WorkSound => "Work completion sound",
            BreakSound => "Break completion sound",
            LongBreakSound => "Long-break sound",
            TestNotification => "Test notification",
            TestSound => "Test sound",
            IdlePausing => "Idle pausing",
            IdleThreshold => "Idle threshold",
            ResumeAfterIdle => "Resume after idle",
            SessionStartHook => "Session-start hook",
            WorkCompleteHook => "Work-complete hook",
            BreakCompleteHook => "Break-complete hook",
            NotesSync => "Sync tasks from notes",
            NotesPath => "Notes folder",
            NotesSyncNow => "Sync now",
        }
    }

    fn kind(self) -> SettingKind {
        use SettingId::*;
        match self {
            WorkMinutes | ShortBreakMinutes | LongBreakMinutes | LongBreakInterval
            | DailyPomodoros | DailyFocusMinutes | WeeklyPomodoros | Volume | IdleThreshold => {
                SettingKind::Adjust
            }
            AutoStartBreaks | AutoStartWork | AutoTransition | CountdownWarnings | ResetCycleDaily
            | CompactLayout | DesktopNotifications | CompletionSound | TerminalBell | IdlePausing
            | ResumeAfterIdle | NotesSync => SettingKind::Toggle,
            Theme | IconMode | Urgency => SettingKind::Cycle,
            WarningThresholds | CustomPalette | WorkSound | BreakSound | LongBreakSound
            | SessionStartHook | WorkCompleteHook | BreakCompleteHook | NotesPath => {
                SettingKind::Edit
            }
            TestNotification | TestSound | NotesSyncNow | ResetCycle => SettingKind::Action,
        }
    }

    fn description(self) -> &'static str {
        use SettingId::*;
        match self {
            WorkMinutes => "Length of a focus session, in minutes.",
            ShortBreakMinutes => "Length of a short break, in minutes.",
            LongBreakMinutes => "Length of a long break, in minutes.",
            LongBreakInterval => "Focus sessions completed before a long break.",
            ResetCycleDaily => "Start the cycle and completed count over every morning.",
            ResetCycle => "Set the completed count to 0 and start at cycle 1.",
            AutoStartBreaks => "Start breaks automatically after a focus session.",
            AutoStartWork => "Start focus automatically after a break.",
            AutoTransition => "Move to the next session when one ends.",
            CountdownWarnings => "Notify as a session approaches its end.",
            WarningThresholds => "Seconds before the end that trigger a warning.",
            DailyPomodoros => "Pomodoros you aim to finish each day.",
            DailyFocusMinutes => "Focus minutes you aim for each day.",
            WeeklyPomodoros => "Pomodoros you aim to finish each week.",
            Theme => "Color palette for the whole interface.",
            IconMode => "Glyph set: nerd-font, unicode, or ascii.",
            CustomPalette => "Edit one color of the custom theme.",
            CompactLayout => "Minimal timer card for small floating windows.",
            DesktopNotifications => "Send desktop notifications through notify-send.",
            Urgency => "Urgency level attached to desktop notifications.",
            CompletionSound => "Play a sound when a session completes.",
            TerminalBell => "Ring the terminal bell from open windows when a session completes.",
            Volume => "Playback volume for completion sounds.",
            WorkSound => "Sound file played after a focus session.",
            BreakSound => "Sound file played after a short break.",
            LongBreakSound => "Sound played after a long break; falls back to the break sound.",
            TestNotification => "Send a notification now to check the setup.",
            TestSound => "Play the completion sound now to check audio.",
            IdlePausing => "Pause the timer while you are away from the computer.",
            IdleThreshold => "Idle minutes before the timer pauses.",
            ResumeAfterIdle => "Resume automatically when you return.",
            SessionStartHook => "Executable run whenever a session starts.",
            WorkCompleteHook => "Executable run when a focus session completes.",
            BreakCompleteHook => "Executable run when a break completes.",
            NotesSync => "Show Markdown checkboxes from your notes as tasks, two-way.",
            NotesPath => "Folder (searched recursively) or Markdown file holding your tasks.",
            NotesSyncNow => "Rescan the notes folder now and report what changed.",
        }
    }
}

enum SettingEntry {
    Section(&'static str),
    Blank,
    Setting(SettingId),
    Note(&'static str),
    ConfigPath,
}

const SETTINGS_ENTRIES: &[SettingEntry] = &[
    SettingEntry::Section("TIMER"),
    SettingEntry::Setting(SettingId::WorkMinutes),
    SettingEntry::Setting(SettingId::ShortBreakMinutes),
    SettingEntry::Setting(SettingId::LongBreakMinutes),
    SettingEntry::Setting(SettingId::LongBreakInterval),
    SettingEntry::Setting(SettingId::ResetCycleDaily),
    SettingEntry::Setting(SettingId::ResetCycle),
    SettingEntry::Setting(SettingId::AutoStartBreaks),
    SettingEntry::Setting(SettingId::AutoStartWork),
    SettingEntry::Setting(SettingId::AutoTransition),
    SettingEntry::Setting(SettingId::CountdownWarnings),
    SettingEntry::Setting(SettingId::WarningThresholds),
    SettingEntry::Blank,
    SettingEntry::Section("GOALS"),
    SettingEntry::Setting(SettingId::DailyPomodoros),
    SettingEntry::Setting(SettingId::DailyFocusMinutes),
    SettingEntry::Setting(SettingId::WeeklyPomodoros),
    SettingEntry::Blank,
    SettingEntry::Section("APPEARANCE"),
    SettingEntry::Setting(SettingId::Theme),
    SettingEntry::Setting(SettingId::IconMode),
    SettingEntry::Setting(SettingId::CustomPalette),
    SettingEntry::Setting(SettingId::CompactLayout),
    SettingEntry::Blank,
    SettingEntry::Section("NOTIFICATIONS & AUDIO"),
    SettingEntry::Setting(SettingId::DesktopNotifications),
    SettingEntry::Setting(SettingId::Urgency),
    SettingEntry::Setting(SettingId::CompletionSound),
    SettingEntry::Setting(SettingId::TerminalBell),
    SettingEntry::Setting(SettingId::Volume),
    SettingEntry::Setting(SettingId::WorkSound),
    SettingEntry::Setting(SettingId::BreakSound),
    SettingEntry::Setting(SettingId::LongBreakSound),
    SettingEntry::Setting(SettingId::TestNotification),
    SettingEntry::Setting(SettingId::TestSound),
    SettingEntry::Blank,
    SettingEntry::Section("IDLE DETECTION & HOOKS"),
    SettingEntry::Setting(SettingId::IdlePausing),
    SettingEntry::Setting(SettingId::IdleThreshold),
    SettingEntry::Setting(SettingId::ResumeAfterIdle),
    SettingEntry::Setting(SettingId::SessionStartHook),
    SettingEntry::Setting(SettingId::WorkCompleteHook),
    SettingEntry::Setting(SettingId::BreakCompleteHook),
    SettingEntry::Blank,
    SettingEntry::Section("NOTES SYNC"),
    SettingEntry::Setting(SettingId::NotesSync),
    SettingEntry::Setting(SettingId::NotesPath),
    SettingEntry::Setting(SettingId::NotesSyncNow),
    SettingEntry::Note("Checkboxes such as `- [ ] Write report` become tasks; `[x]` means done."),
    SettingEntry::Note("Add `🍅 4` to a checkbox to set its Pomodoro target."),
    SettingEntry::Blank,
    SettingEntry::Section("KEYBOARD"),
    SettingEntry::Note("Select a setting with the arrow keys, then use left/right or enter."),
    SettingEntry::Note("Shortcuts can be changed with `pomotui key list` and `pomotui key set`."),
    SettingEntry::ConfigPath,
];

pub fn setting_count() -> usize {
    SETTINGS_ENTRIES
        .iter()
        .filter(|entry| matches!(entry, SettingEntry::Setting(_)))
        .count()
}

pub fn setting_at(index: usize) -> Option<SettingId> {
    SETTINGS_ENTRIES
        .iter()
        .filter_map(|entry| match entry {
            SettingEntry::Setting(id) => Some(*id),
            _ => None,
        })
        .nth(index)
}

fn on_off(value: bool) -> String {
    if value { "on".into() } else { "off".into() }
}

fn setting_path(value: Option<&str>, fallback: &str) -> String {
    truncate(value.unwrap_or(fallback), 28)
}

pub fn setting_value(config: &AppConfig, id: SettingId) -> String {
    use SettingId::*;
    match id {
        WorkMinutes => format!("{} min", config.timer.work_minutes),
        ShortBreakMinutes => format!("{} min", config.timer.short_break_minutes),
        LongBreakMinutes => format!("{} min", config.timer.long_break_minutes),
        LongBreakInterval => format!("{} sessions", config.timer.long_break_interval),
        ResetCycleDaily => on_off(config.timer.reset_cycle_daily),
        ResetCycle => "start at cycle 1".into(),
        AutoStartBreaks => on_off(config.timer.auto_start_breaks),
        AutoStartWork => on_off(config.timer.auto_start_work),
        AutoTransition => on_off(config.timer.auto_transition),
        CountdownWarnings => on_off(config.notifications.countdown_warnings),
        WarningThresholds => {
            if config.timer.countdown_warning_seconds.is_empty() {
                "none".into()
            } else {
                config
                    .timer
                    .countdown_warning_seconds
                    .iter()
                    .map(|seconds| format!("{seconds}s"))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        }
        DailyPomodoros => config.goals.daily_pomodoros.to_string(),
        DailyFocusMinutes => format!("{} min", config.goals.daily_focus_minutes),
        WeeklyPomodoros => config.goals.weekly_pomodoros.to_string(),
        Theme => config.appearance.theme.clone(),
        IconMode => config.appearance.icon_mode.clone(),
        CustomPalette => "7 colors".into(),
        CompactLayout => on_off(config.appearance.compact_mode),
        DesktopNotifications => on_off(config.notifications.enabled),
        Urgency => config.notifications.urgency.clone(),
        CompletionSound => on_off(config.notifications.sound_enabled),
        TerminalBell => on_off(config.notifications.terminal_bell),
        Volume => format!("{}%", config.audio.volume),
        WorkSound => setting_path(config.audio.work_complete.as_deref(), "not set"),
        BreakSound => setting_path(config.audio.break_complete.as_deref(), "not set"),
        LongBreakSound => setting_path(
            config.audio.long_break_complete.as_deref(),
            "break fallback",
        ),
        TestNotification => "send a test".into(),
        TestSound => "play a test".into(),
        IdlePausing => on_off(config.idle_detection.enabled),
        IdleThreshold => format!("{} min", config.idle_detection.pause_after_minutes),
        ResumeAfterIdle => on_off(config.idle_detection.resume_after_idle),
        SessionStartHook => setting_path(config.hooks.on_session_start.as_deref(), "not set"),
        WorkCompleteHook => setting_path(config.hooks.on_work_complete.as_deref(), "not set"),
        BreakCompleteHook => setting_path(config.hooks.on_break_complete.as_deref(), "not set"),
        NotesSync => on_off(config.notes_sync.enabled),
        NotesPath => setting_path(config.notes_sync.path.as_deref(), "not set"),
        NotesSyncNow => "sync now".into(),
    }
}

// ---------------------------------------------------------------------------
// In-TUI text input
// ---------------------------------------------------------------------------

/// The last frame the dashboard drew, used as a dimmed backdrop behind the input modal.
#[derive(Clone)]
pub struct Snapshot {
    buffer: Buffer,
    theme: Theme,
    ascii: bool,
}

static LAST_FRAME: Mutex<Option<Snapshot>> = Mutex::new(None);
static REDRAW: AtomicBool = AtomicBool::new(false);

pub fn remember_frame(buffer: &Buffer, theme: Theme, icon_mode: IconMode) {
    if let Ok(mut slot) = LAST_FRAME.lock() {
        match slot.as_mut() {
            Some(snapshot) => {
                snapshot.buffer.clone_from(buffer);
                snapshot.theme = theme;
                snapshot.ascii = icon_mode == IconMode::Ascii;
            }
            None => {
                *slot = Some(Snapshot {
                    buffer: buffer.clone(),
                    theme,
                    ascii: icon_mode == IconMode::Ascii,
                });
            }
        }
    }
}

pub fn last_frame() -> Option<Snapshot> {
    LAST_FRAME.lock().ok().and_then(|slot| slot.clone())
}

/// Asks the main loop to repaint every cell on its next frame (after a modal drew over it).
pub fn request_redraw() {
    REDRAW.store(true, Ordering::SeqCst);
}

pub fn take_redraw_request() -> bool {
    REDRAW.swap(false, Ordering::SeqCst)
}

/// Draws a centered text-input modal over a dimmed copy of the last frame.
/// `cursor` is a character index into `input`.
pub fn draw_prompt(
    f: &mut Frame,
    snapshot: Option<&Snapshot>,
    label: &str,
    input: &str,
    cursor: usize,
) {
    let area = f.area();
    let theme = snapshot
        .map(|snapshot| snapshot.theme)
        .unwrap_or_else(|| pomotui::themes::get("catppuccin-mocha"));
    let ascii = snapshot.is_some_and(|snapshot| snapshot.ascii);
    let p = Pal::new(&theme);
    let g = glyphs(ascii);
    draw_backdrop(f, snapshot, &p);
    if area.width == 0 || area.height == 0 {
        return;
    }

    let width = area.width.saturating_sub(4).clamp(1, 72);
    let text_w = width.saturating_sub(4) as usize;
    let label_lines = wrap(label, text_w.max(1));
    let height = (label_lines.len() as u16 + 7).min(area.height);
    let modal = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    );
    f.render_widget(Clear, modal);
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(p.accent))
        .style(Style::default().fg(p.fg).bg(p.bg))
        .padding(Padding::horizontal(1))
        .title(Line::from(vec![
            Span::raw(" "),
            Span::styled(
                "Input",
                Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
        ]));
    block = if ascii {
        block.border_set(ASCII_BORDER)
    } else {
        block.border_type(BorderType::Rounded)
    };
    let inner = block.inner(modal);
    f.render_widget(block, modal);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let mut y = 0u16;
    for line in &label_lines {
        if y + 4 > inner.height && y > 0 {
            break;
        }
        f.render_widget(
            Paragraph::new(Span::styled(line.clone(), Style::default().fg(p.fg))),
            row_at(inner, y),
        );
        y += 1;
    }
    y += 1;

    // Input field: a lifted surface with a prompt marker and horizontal scrolling.
    let field = row_at(inner, y.min(inner.height.saturating_sub(1)));
    if field.height > 0 {
        f.buffer_mut()
            .set_style(field, Style::default().bg(p.surface));
        let prefix = if ascii { "> " } else { "› " };
        let room = (field.width as usize).saturating_sub(tw(prefix) + 1).max(1);
        let characters: Vec<char> = input.chars().collect();
        let cursor = cursor.min(characters.len());
        let mut start = 0;
        while characters[start..cursor].iter().map(|c| char_w(*c)).sum::<usize>() >= room {
            start += 1;
        }
        let mut visible = String::new();
        let mut used = 0;
        for character in &characters[start..] {
            let width = char_w(*character);
            if used + width > room {
                break;
            }
            visible.push(*character);
            used += width;
        }
        let cursor_x = tw(prefix)
            + characters[start..cursor]
                .iter()
                .map(|c| char_w(*c))
                .sum::<usize>();
        let mut spans = vec![Span::styled(
            prefix,
            Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
        )];
        if characters.is_empty() {
            spans.push(Span::styled("type here", Style::default().fg(p.faint)));
        } else {
            spans.push(Span::styled(visible, Style::default().fg(p.fg)));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), field);
        let x = field.x + (cursor_x as u16).min(field.width.saturating_sub(1));
        f.set_cursor_position(Position::new(x, field.y));
    }

    if inner.height >= 2 {
        let chip = |key: &str, label: &str| -> Vec<Span<'static>> {
            vec![
                Span::styled(
                    format!(" {key} "),
                    Style::default()
                        .fg(p.accent)
                        .bg(p.surface)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!(" {label}"), Style::default().fg(p.muted)),
            ]
        };
        let mut spans = chip("enter", "confirm");
        spans.push(Span::raw("   "));
        spans.extend(chip("esc", "cancel"));
        if inner.width >= 44 {
            spans.push(Span::raw("   "));
            spans.extend(chip("ctrl+u", "clear"));
        }
        let _ = g;
        f.render_widget(
            Paragraph::new(Line::from(spans)),
            row_at(inner, inner.height - 1),
        );
    }
}

// ---------------------------------------------------------------------------
// Task switcher
// ---------------------------------------------------------------------------

/// An open task offered by the task switcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerEntry {
    pub name: String,
    pub subject: String,
    pub due: Option<NaiveDate>,
    pub active: bool,
}

/// Draws the task switcher over a dimmed copy of the last frame: a search field, then the
/// matching tasks grouped under their subjects. `selected` indexes `entries`, which the caller
/// has already filtered and ordered by subject.
#[allow(clippy::too_many_arguments)]
pub fn draw_picker(
    f: &mut Frame,
    snapshot: Option<&Snapshot>,
    query: &str,
    cursor: usize,
    entries: &[PickerEntry],
    selected: usize,
    note_subjects: &[&str],
    today: NaiveDate,
) {
    // Reuse the prompt's backdrop and frame, then draw the list into the modal.
    let area = f.area();
    let theme = snapshot
        .map(|snapshot| snapshot.theme)
        .unwrap_or_else(|| pomotui::themes::get("catppuccin-mocha"));
    let ascii = snapshot.is_some_and(|snapshot| snapshot.ascii);
    let p = Pal::new(&theme);
    let g = glyphs(ascii);
    draw_backdrop(f, snapshot, &p);
    if area.width < 4 || area.height < 4 {
        return;
    }
    let width = area.width.saturating_sub(4).clamp(1, 76);
    let height = area.height.saturating_sub(2).clamp(1, 24);
    let modal = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    );
    f.render_widget(Clear, modal);
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(p.accent))
        .style(Style::default().fg(p.fg).bg(p.bg))
        .padding(Padding::horizontal(1))
        .title(Line::from(vec![
            Span::raw(" "),
            Span::styled(
                "Switch task",
                Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  {} open", entries.len()),
                Style::default().fg(p.muted),
            ),
            Span::raw(" "),
        ]));
    block = if ascii {
        block.border_set(ASCII_BORDER)
    } else {
        block.border_type(BorderType::Rounded)
    };
    let inner = block.inner(modal);
    f.render_widget(block, modal);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let inner_w = inner.width as usize;

    // Search field.
    let field = row_at(inner, 0);
    f.buffer_mut().set_style(field, Style::default().bg(p.surface));
    let prefix = if ascii { "> " } else { "› " };
    let characters: Vec<char> = query.chars().collect();
    let cursor = cursor.min(characters.len());
    let room = inner_w.saturating_sub(tw(prefix) + 1).max(1);
    let mut start = 0;
    while characters[start..cursor].iter().map(|c| char_w(*c)).sum::<usize>() >= room {
        start += 1;
    }
    let visible: String = characters[start..].iter().collect();
    let mut spans = vec![Span::styled(
        prefix,
        Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
    )];
    if characters.is_empty() {
        spans.push(Span::styled("type to search tasks and subjects", Style::default().fg(p.faint)));
    } else {
        spans.push(Span::styled(fit_with(&visible, room, ""), Style::default().fg(p.fg)));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), field);
    let cursor_x = tw(prefix)
        + characters[start..cursor].iter().map(|c| char_w(*c)).sum::<usize>();
    f.set_cursor_position(Position::new(
        field.x + (cursor_x as u16).min(field.width.saturating_sub(1)),
        field.y,
    ));

    // Rows: a heading whenever the subject changes, then its tasks.
    let footer_h = u16::from(inner.height >= 6);
    let list = Rect::new(
        inner.x,
        inner.y + 2.min(inner.height),
        inner.width,
        inner.height.saturating_sub(2 + footer_h),
    );
    enum Row<'a> {
        Heading(&'a str),
        Task(usize),
    }
    let mut rows = Vec::new();
    let mut last: Option<&str> = None;
    for (index, entry) in entries.iter().enumerate() {
        if last != Some(entry.subject.as_str()) {
            rows.push(Row::Heading(&entry.subject));
            last = Some(&entry.subject);
        }
        rows.push(Row::Task(index));
    }
    let selected_row = rows
        .iter()
        .position(|row| matches!(row, Row::Task(index) if *index == selected))
        .unwrap_or(0);
    let height = list.height as usize;
    // Scroll just enough to keep the selection visible (its heading sits above it).
    let offset = (selected_row + 1).saturating_sub(height);
    if entries.is_empty() && list.height > 0 {
        f.render_widget(
            Paragraph::new(Span::styled(
                if query.is_empty() { "No open tasks" } else { "No matching tasks" },
                Style::default().fg(p.muted),
            ))
            .alignment(Alignment::Center),
            row_at(list, list.height / 2),
        );
    }
    let palette = |name: &str| subject_color_in(&p, note_subjects, name);
    for (line, row) in rows.iter().enumerate().skip(offset).take(height) {
        let rect = row_at(list, (line - offset) as u16);
        match row {
            Row::Heading(subject) => {
                let color = palette(subject);
                f.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(subject.to_string(), Style::default().fg(color).add_modifier(Modifier::BOLD)),
                        Span::raw(" "),
                        Span::styled(
                            g.rule.repeat(inner_w.saturating_sub(tw(subject) + 1)),
                            Style::default().fg(p.line),
                        ),
                    ])),
                    rect,
                );
            }
            Row::Task(index) => {
                let entry = &entries[*index];
                let is_selected = *index == selected;
                let due = entry.due.map(|due| due_label(&p, due, today, false));
                let due_w = due.as_ref().map_or(0, |(label, _)| tw(label) + 2);
                let marker = if entry.active { "●" } else { "○" };
                let marker = if ascii { if entry.active { "*" } else { "o" } } else { marker };
                let name_w = inner_w.saturating_sub(5 + due_w);
                let mut spans = vec![
                    Span::styled(
                        if is_selected { g.select } else { " " },
                        Style::default().fg(p.accent),
                    ),
                    Span::raw(" "),
                    Span::styled(
                        format!("{marker} "),
                        Style::default().fg(if entry.active { p.accent } else { p.faint }),
                    ),
                    Span::styled(
                        pad_with(&entry.name, name_w, g.ellipsis),
                        if is_selected {
                            Style::default().fg(p.fg).add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(p.fg)
                        },
                    ),
                ];
                if let Some((label, color)) = due {
                    spans.push(Span::styled(format!("  {label}"), Style::default().fg(color)));
                }
                if is_selected {
                    f.buffer_mut().set_style(rect, Style::default().bg(p.select));
                }
                f.render_widget(Paragraph::new(Line::from(spans)), rect);
            }
        }
    }

    if footer_h > 0 {
        let chip = |key: &str, label: &str| -> Vec<Span<'static>> {
            vec![
                Span::styled(
                    format!(" {key} "),
                    Style::default().fg(p.accent).bg(p.surface).add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!(" {label}"), Style::default().fg(p.muted)),
            ]
        };
        let mut spans = chip("enter", "focus on it");
        spans.push(Span::raw("   "));
        spans.extend(chip(if ascii { "up/down" } else { "↑↓" }, "move"));
        spans.push(Span::raw("   "));
        spans.extend(chip("esc", "cancel"));
        f.render_widget(Paragraph::new(Line::from(spans)), row_at(inner, inner.height - 1));
    }
}

/// Fills the frame with a dimmed copy of the snapshot (or the theme background without one).
fn draw_backdrop(f: &mut Frame, snapshot: Option<&Snapshot>, p: &Pal) {
    let area = f.area();
    f.render_widget(Block::default().style(Style::default().fg(p.fg).bg(p.bg)), area);
    if let Some(snapshot) = snapshot {
        let shared = area.intersection(snapshot.buffer.area);
        let buf = f.buffer_mut();
        for y in shared.top()..shared.bottom() {
            for x in shared.left()..shared.right() {
                if let (Some(source), Some(target)) =
                    (snapshot.buffer.cell((x, y)), buf.cell_mut((x, y)))
                {
                    *target = source.clone();
                    match mix(target.fg, p.bg, 0.65) {
                        Some(color) => {
                            target.set_fg(color);
                        }
                        None => {
                            target.set_style(Style::default().add_modifier(Modifier::DIM));
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pomotui::core::Status;
    use pomotui::storage::{AppConfig, Task};
    use ratatui::{Terminal, backend::TestBackend};
    use uuid::Uuid;

    #[derive(Default)]
    struct Options {
        compact: bool,
        zen: bool,
        history_detail: bool,
        icon_mode: Option<IconMode>,
        selected: usize,
        theme: Option<&'static str>,
        flash: bool,
        notice: Option<(&'static str, NoticeKind)>,
        folder: Option<&'static str>,
        outdated: bool,
    }

    fn status() -> Status {
        Status {
            session: SessionKind::Work,
            remaining_seconds: 1_500,
            duration_seconds: 1_500,
            running: false,
            completed_work_sessions: 1,
            cycle_position: 2,
            task: Some("Study mathematics".into()),
            started_at: None,
            session_id: Uuid::new_v4(),
            recovered: false,
            finished: false,
        }
    }

    fn task(name: &str) -> Task {
        Task {
            id: Uuid::new_v4(),
            name: name.into(),
            created_at: chrono::Utc::now(),
            target_pomodoros: Some(8),
            completed: false,
            due: None,
            source: None,
        }
    }

    fn record() -> SessionRecord {
        SessionRecord {
            session_id: Uuid::new_v4(),
            session: SessionKind::Work,
            started_at: Some(chrono::Utc::now()),
            ended_at: chrono::Utc::now(),
            actual_duration_seconds: 1_500,
            configured_duration_seconds: 1_500,
            outcome: SessionOutcome::Completed,
            task: Some("Study mathematics".into()),
        }
    }

    fn render(
        width: u16,
        height: u16,
        screen: Screen,
        configure: impl FnOnce(&mut Status, &mut Vec<Task>, &mut Vec<SessionRecord>, &mut Options),
    ) -> (String, HitAreas) {
        let mut status = status();
        let mut tasks = vec![task("Study mathematics"), task("Read a book")];
        let mut history = vec![record()];
        let mut options = Options::default();
        configure(&mut status, &mut tasks, &mut history, &mut options);
        let config = AppConfig::default();
        let icon_mode = options.icon_mode.unwrap_or(IconMode::Unicode);
        let subjects = subjects(&tasks, &[]);
        let visible: Vec<Task> = tasks
            .iter()
            .filter(|task| {
                options
                    .folder
                    .is_none_or(|folder| task.subject().eq_ignore_ascii_case(folder))
            })
            .cloned()
            .collect();
        let view = View {
            status: &status,
            compact: options.compact,
            zen: options.zen,
            remote: false,
            theme: pomotui::themes::get(options.theme.unwrap_or("catppuccin-mocha")),
            icon_mode,
            icons: pomotui::icons::get(icon_mode.label()),
            config: &config,
            screen,
            tasks: &visible,
            all_tasks: &tasks,
            subjects: &subjects,
            task_folder: options.folder,
            history: &history,
            visible_history: &history,
            selected: options.selected,
            connection_error: None,
            completion_flash: options.flash,
            history_detail: options.history_detail,
            task_filter: "",
            task_sort: 0,
            animation_phase: 0,
            now: Local::now(),
            scroll: 0,
            history_date: None,
            history_session: None,
            history_task: None,
            daemon_outdated: options.outdated,
            notice: options.notice,
        };
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut hits = HitAreas::default();
        terminal.draw(|frame| hits = draw(frame, &view)).unwrap();
        let rendered = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<Vec<_>>()
            .join("");
        (rendered, hits)
    }

    const ALL_SCREENS: [Screen; 6] = [
        Screen::Dashboard,
        Screen::Tasks,
        Screen::History,
        Screen::Statistics,
        Screen::Settings,
        Screen::Help,
    ];

    #[test]
    fn dashboard_renders_wide_and_narrow_layouts() {
        let (wide, hits) = render(120, 40, Screen::Dashboard, |_, _, _, _| {});
        assert!(wide.contains("POMOTUI"));
        assert!(wide.contains("Today"));
        assert!(wide.contains("Cycle"));
        assert!(wide.contains("Study mathematics"));
        assert!(!hits.targets.is_empty(), "navigation should be clickable");
        assert!(
            hits.targets
                .iter()
                .any(|(target, _)| *target == HitTarget::Nav(Screen::Tasks)),
            "header tabs should be clickable"
        );

        let (narrow, _) = render(44, 20, Screen::Dashboard, |_, _, _, _| {});
        assert!(narrow.contains("Focus"));
        assert!(narrow.contains("█"));
        let (tiny, _) = render(20, 5, Screen::Dashboard, |_, _, _, _| {});
        assert!(!tiny.is_empty());
    }

    #[test]
    fn dashboard_shows_large_digits_and_compact_mode() {
        let (wide, _) = render(120, 40, Screen::Dashboard, |_, _, _, _| {});
        assert!(
            wide.contains('█'),
            "large timer digits should use block glyphs"
        );
        let (compact, _) = render(44, 10, Screen::Dashboard, |_, _, _, options| {
            options.compact = true;
        });
        assert!(compact.contains("Focus"));
        assert!(compact.contains("Study mathematics"));
        let (zen, hits) = render(100, 30, Screen::Dashboard, |_, _, _, options| {
            options.zen = true;
        });
        assert!(zen.contains("F O C U S"));
        assert!(zen.contains('█'));
        assert!(hits.targets.iter().all(|(target, _)| *target == HitTarget::Timer));
        assert!(hits.hit(50, 10).is_some(), "the zen digits start and pause the timer");
    }

    #[test]
    fn timer_states_are_labelled() {
        let (ready, _) = render(120, 40, Screen::Dashboard, |_, _, _, _| {});
        assert!(ready.contains("READY"));
        let (running, _) = render(120, 40, Screen::Dashboard, |status, _, _, _| {
            status.running = true;
            status.remaining_seconds = 600;
        });
        assert!(running.contains("RUNNING"));
        assert!(running.contains("ends"));
        let (paused, _) = render(120, 40, Screen::Dashboard, |status, _, _, _| {
            status.remaining_seconds = 600;
        });
        assert!(paused.contains("PAUSED"));
        let (flash, _) = render(120, 40, Screen::Dashboard, |_, _, _, options| {
            options.flash = true;
        });
        assert!(flash.contains("SESSION COMPLETE"));
    }

    #[test]
    fn tasks_history_and_statistics_render_real_data() {
        let (tasks, hits) = render(120, 30, Screen::Tasks, |_, _, _, _| {});
        assert!(tasks.contains("Study mathematics"));
        assert!(tasks.contains("POMODOROS"));
        assert!(tasks.contains("Task details"));
        assert!(hits.targets.iter().any(|(target, _)| *target == HitTarget::Row(1)));

        let (history, _) = render(120, 30, Screen::History, |_, _, _, _| {});
        assert!(history.contains("completed"));
        assert!(history.contains("Session details"));

        let (detail, hits) = render(120, 30, Screen::History, |_, _, _, options| {
            options.history_detail = true;
        });
        assert!(detail.contains("Session details"));
        assert!(detail.contains("Task"));
        assert!(hits.targets.is_empty(), "the popup blocks clicks underneath");

        let (statistics, _) = render(120, 36, Screen::Statistics, |_, _, _, _| {});
        assert!(statistics.contains("Last 7 days"));
        assert!(statistics.contains("Focus by task"));
        assert!(statistics.contains("STREAK"));
        assert!(statistics.contains("Month:"));
        assert!(statistics.contains("avg"));
        assert!(statistics.contains("Last 30 days"));
    }

    #[test]
    fn notices_replace_the_footer_on_every_screen() {
        for screen in ALL_SCREENS {
            let (output, _) = render(110, 30, screen, |_, _, _, options| {
                options.notice = Some(("Task already exists", NoticeKind::Error));
            });
            assert!(output.contains("Task already exists"), "{screen:?}");
        }
        for configure in [
            (|_: &mut Status, _: &mut Vec<Task>, _: &mut Vec<SessionRecord>, o: &mut Options| {
                o.zen = true;
                o.notice = Some(("Press d again", NoticeKind::Warning));
            }) as fn(&mut Status, &mut Vec<Task>, &mut Vec<SessionRecord>, &mut Options),
            |_, _, _, o| {
                o.compact = true;
                o.notice = Some(("Press d again", NoticeKind::Warning));
            },
        ] {
            let (output, _) = render(60, 14, Screen::Dashboard, configure);
            assert!(output.contains("Press d again"));
        }
        let (ascii, _) = render(100, 30, Screen::Tasks, |_, _, _, options| {
            options.icon_mode = Some(IconMode::Ascii);
            options.notice = Some(("Deleted", NoticeKind::Success));
        });
        assert!(ascii.is_ascii());
    }

    #[test]
    fn session_buttons_and_digits_are_clickable() {
        for (width, height) in [(120, 40), (80, 26), (50, 18)] {
            let (_, hits) = render(width, height, Screen::Dashboard, |_, _, _, _| {});
            for session in [
                SessionKind::Work,
                SessionKind::ShortBreak,
                SessionKind::LongBreak,
            ] {
                let (_, rect) = hits
                    .targets
                    .iter()
                    .find(|(target, _)| *target == HitTarget::Session(session))
                    .unwrap_or_else(|| panic!("{session:?} button at {width}x{height}"));
                assert_eq!(hits.hit(rect.x, rect.y), Some(HitTarget::Session(session)));
                assert_eq!(
                    hits.hit(rect.x + rect.width - 1, rect.y),
                    Some(HitTarget::Session(session))
                );
            }
            assert!(hits.targets.iter().any(|(target, _)| *target == HitTarget::Timer));
        }
        let (_, help) = render(120, 20, Screen::Help, |_, _, _, _| {});
        assert!(help.scroll_limit().is_some_and(|limit| limit > 0));
    }

    fn from_note(name: &str, note: &str) -> Task {
        Task {
            source: Some(pomotui::storage::TaskSource {
                file: std::path::PathBuf::from(format!("/vault/{note}.md")),
                line: 0,
            }),
            ..task(name)
        }
    }

    #[test]
    fn subjects_come_from_note_titles() {
        let tasks = vec![
            from_note("Problem set 4", "Math"),
            Task {
                completed: true,
                ..from_note("Quiz prep", "Math")
            },
            from_note("Essay draft", "history"),
            task("Laundry"),
        ];
        let empty_note = std::path::PathBuf::from("/vault/Chemistry.md");
        let found = subjects(&tasks, &[empty_note.clone()]);
        let names: Vec<_> = found.iter().map(|subject| subject.name.as_str()).collect();
        assert_eq!(names, vec!["Chemistry", "history", "Math", "Other"]);
        let math = &found[2];
        assert_eq!((math.open, math.total), (1, 2));
        assert_eq!(found[0].file, Some(empty_note));
        assert_eq!(found[3].file, None);
        assert!(subjects(&[task("Laundry")], &[]).is_empty(), "no notes, no sidebar");
    }

    #[test]
    fn subject_sidebar_filters_and_is_clickable() {
        let setup = |options: &mut Options, tasks: &mut Vec<Task>| {
            *tasks = vec![
                from_note("Problem set 4", "Math"),
                from_note("Essay draft", "History"),
                task("Laundry"),
            ];
            options.selected = 0;
        };
        let (all, hits) = render(130, 30, Screen::Tasks, |_, tasks, _, options| {
            setup(options, tasks)
        });
        for text in ["Subjects", "All", "History", "Math", "Other", "SUBJECT", "Essay draft"] {
            assert!(all.contains(text), "{text} missing in All view");
        }
        for index in 0..4 {
            assert!(
                hits.targets
                    .iter()
                    .any(|(target, _)| *target == HitTarget::Folder(index)),
                "folder row {index} should be clickable"
            );
        }
        let (math, _) = render(130, 30, Screen::Tasks, |_, tasks, _, options| {
            setup(options, tasks);
            options.folder = Some("Math");
        });
        assert!(math.contains("Problem set 4"));
        assert!(!math.contains("Essay draft"));
        assert!(!math.contains("SUBJECT"), "the subject column is only in All");
        let (narrow, _) = render(60, 24, Screen::Tasks, |_, tasks, _, options| {
            setup(options, tasks);
            options.folder = Some("Math");
        });
        assert!(narrow.contains("subject"), "narrow terminals name the subject in the toolbar");
    }

    #[test]
    fn statistics_break_focus_down_by_subject() {
        let (stats, _) = render(130, 40, Screen::Statistics, |_, tasks, _, _| {
            *tasks = vec![from_note("Study mathematics", "Math")];
        });
        assert!(stats.contains("Focus by subject"));
        assert!(stats.contains("Math"));
        let (plain, _) = render(130, 40, Screen::Statistics, |_, _, _, _| {});
        assert!(!plain.contains("Focus by subject"));
    }

    #[test]
    fn due_dates_read_relative_to_today() {
        let p = Pal::new(&pomotui::themes::get("nord"));
        let today = NaiveDate::from_ymd_opt(2026, 11, 26).unwrap();
        let day = |offset: i64| today + chrono::Duration::days(offset);
        assert_eq!(due_label(&p, day(-2), today, false), ("2d late".into(), p.error));
        assert_eq!(due_label(&p, day(0), today, false), ("today".into(), p.warning));
        assert_eq!(due_label(&p, day(1), today, false), ("tomorrow".into(), p.warning));
        assert_eq!(due_label(&p, day(3), today, false).0, "Sun 29");
        assert_eq!(due_label(&p, day(20), today, false).0, "16 Dec");
        assert_eq!(due_label(&p, day(-2), today, true).1, p.faint, "done tasks are calm");
    }

    #[test]
    fn due_column_subject_colors_and_outdated_daemon() {
        let today = Local::now().date_naive();
        let (tasks, _) = render(130, 30, Screen::Tasks, |_, tasks, _, _| {
            *tasks = vec![
                Task {
                    due: Some(today + chrono::Duration::days(1)),
                    ..from_note("Problem set 4", "Math")
                },
                Task {
                    due: Some(today - chrono::Duration::days(3)),
                    ..from_note("Essay draft", "History")
                },
                from_note("Revise chapter 2", "Math"),
            ];
        });
        for text in ["DUE", "tomorrow", "3d late", "Due"] {
            assert!(tasks.contains(text), "{text} missing");
        }
        let p = Pal::new(&pomotui::themes::get("catppuccin-mocha"));
        let names = ["History", "Math"];
        assert_ne!(
            subject_color_in(&p, &names, "History"),
            subject_color_in(&p, &names, "Math")
        );
        assert_eq!(subject_color_in(&p, &names, "Other"), p.muted);

        let (header, _) = render(130, 30, Screen::Dashboard, |_, _, _, options| {
            options.outdated = true;
        });
        assert!(header.contains("daemon outdated"));
    }

    #[test]
    fn task_switcher_groups_by_subject() {
        let entry = |name: &str, subject: &str, active: bool| PickerEntry {
            name: name.into(),
            subject: subject.into(),
            due: None,
            active,
        };
        let entries = vec![
            entry("Essay draft", "History", false),
            entry("Problem set 4", "Math", true),
            entry("Revise chapter 2", "Math", false),
            entry("Laundry", "Other", false),
        ];
        let today = NaiveDate::from_ymd_opt(2026, 11, 26).unwrap();
        for (width, height, ascii) in [(100, 30, false), (40, 8, false), (100, 30, true), (3, 3, false)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            let snapshot = Snapshot {
                buffer: Buffer::empty(Rect::new(0, 0, width, height)),
                theme: pomotui::themes::get("catppuccin-mocha"),
                ascii,
            };
            terminal
                .draw(|f| {
                    draw_picker(f, Some(&snapshot), "", 0, &entries, 2, &["History", "Math"], today)
                })
                .unwrap();
            let screen: String = terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect();
            if width == 100 {
                for text in ["Switch task", "History", "Math", "Other", "Revise chapter 2"] {
                    assert!(screen.contains(text), "{text} missing");
                }
                if ascii {
                    assert!(screen.is_ascii(), "the switcher stays ASCII in ascii mode");
                }
            }
        }
        let mut terminal = Terminal::new(TestBackend::new(60, 12)).unwrap();
        terminal
            .draw(|f| draw_picker(f, None, "zzz", 3, &[], 0, &[], today))
            .unwrap();
    }

    #[test]
    fn empty_lists_explain_themselves() {
        let (tasks, _) = render(100, 24, Screen::Tasks, |_, tasks, _, _| tasks.clear());
        assert!(tasks.contains("No tasks yet"));
        let (history, _) = render(100, 24, Screen::History, |_, _, history, _| history.clear());
        assert!(history.contains("No sessions recorded yet"));
    }

    #[test]
    fn settings_help_and_recovery_render() {
        let (settings, hits) = render(120, 32, Screen::Settings, |_, _, _, _| {});
        assert!(settings.contains("TIMER"));
        assert!(settings.contains("Work session"));
        assert!(settings.contains("APPEARANCE"));
        assert!(settings.contains("change"));
        assert!(settings.contains("toggle/edit"));
        assert!(settings.contains("Length of a focus session"));
        assert!(
            hits.targets
                .iter()
                .any(|(target, _)| *target == HitTarget::Row(0)),
            "settings rows should be clickable"
        );

        let (last, _) = render(100, 24, Screen::Settings, |_, _, _, options| {
            options.selected = setting_count() - 1;
        });
        assert!(last.contains("Break-complete hook"));

        let (help, _) = render(120, 32, Screen::Help, |_, _, _, _| {});
        assert!(help.contains("Keyboard shortcuts"));
        assert!(help.contains("Start, pause"));
        assert!(help.contains("MOUSE"));

        let (recovery, _) = render(100, 30, Screen::Dashboard, |status, _, _, _| {
            status.recovered = true;
        });
        assert!(recovery.contains("Session recovery"));
        assert!(recovery.contains("Keep this session"));
    }

    #[test]
    fn settings_have_stable_selectable_targets() {
        use std::collections::HashSet;

        let mut seen = HashSet::new();
        for index in 0..setting_count() {
            let id = setting_at(index).expect("every settings row must have an action");
            assert!(seen.insert(id), "duplicate setting action");
            assert!(!id.description().is_empty());
        }
        assert_eq!(seen.len(), setting_count());
        assert_eq!(setting_at(0), Some(SettingId::WorkMinutes));
        assert_eq!(setting_at(setting_count()), None);

        let config = AppConfig::default();
        assert_eq!(setting_value(&config, SettingId::WorkMinutes), "25 min");
        assert_eq!(setting_value(&config, SettingId::AutoStartBreaks), "off");
        assert_eq!(setting_value(&config, SettingId::Theme), "catppuccin-mocha");
    }

    #[test]
    fn settings_rows_map_clicks_to_the_right_setting() {
        let (_, hits) = render(100, 30, Screen::Settings, |_, _, _, options| {
            options.selected = 5;
        });
        let mut rows: Vec<_> = hits
            .targets
            .iter()
            .filter_map(|(target, rect)| match target {
                HitTarget::Row(index) => Some((*index, rect.y)),
                _ => None,
            })
            .collect();
        rows.sort();
        assert!(rows.windows(2).all(|pair| pair[0].1 < pair[1].1));
    }

    #[test]
    fn ascii_mode_renders_only_ascii() {
        for screen in ALL_SCREENS {
            for (width, height) in [(120, 40), (70, 24)] {
                let (output, _) = render(width, height, screen, |_, _, _, options| {
                    options.icon_mode = Some(IconMode::Ascii);
                });
                assert!(
                    output.is_ascii(),
                    "{screen:?} at {width}x{height} drew non-ASCII text in ascii mode"
                );
            }
        }
        for configure in [
            (|_: &mut Status, _: &mut Vec<Task>, _: &mut Vec<SessionRecord>, o: &mut Options| {
                o.icon_mode = Some(IconMode::Ascii);
                o.zen = true;
            }) as fn(&mut Status, &mut Vec<Task>, &mut Vec<SessionRecord>, &mut Options),
            |_, _, _, o| {
                o.icon_mode = Some(IconMode::Ascii);
                o.compact = true;
            },
            |s, _, _, o| {
                o.icon_mode = Some(IconMode::Ascii);
                s.recovered = true;
            },
        ] {
            let (output, _) = render(100, 30, Screen::Dashboard, configure);
            assert!(output.is_ascii());
        }
    }

    #[test]
    fn big_digit_widths_match_their_rendering() {
        for time in ["25:00", "1:05:00", "00:09"] {
            for size in [Digits::Xl, Digits::Large] {
                let lines = big_lines(time, size, '#');
                assert_eq!(lines.len(), size.rows() as usize);
                for line in lines {
                    assert_eq!(line.chars().count(), big_width(time, size));
                }
            }
        }
    }

    #[test]
    fn text_helpers_respect_display_width() {
        assert_eq!(fit_with("abcdef", 4, "…"), "abc…");
        assert_eq!(fit_with("abc", 4, "…"), "abc");
        assert_eq!(tw(&pad_with("ab", 5, "…")), 5);
        assert_eq!(fit_with("abcdef", 2, "..."), "");
        assert_eq!(wrap("one two three", 7), vec!["one two", "three"]);
        assert_eq!(wrap("", 5), vec![String::new()]);
        assert!(wrap("abcdefghij", 4).iter().all(|line| tw(line) <= 4));
    }

    #[test]
    fn prompt_modal_renders_over_the_last_frame() {
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut background = Buffer::empty(Rect::new(0, 0, 80, 24));
        background.set_string(0, 0, "BACKDROP", Style::default());
        let snapshot = Snapshot {
            buffer: background,
            theme: pomotui::themes::get("nord"),
            ascii: false,
        };
        terminal
            .draw(|frame| {
                draw_prompt(frame, Some(&snapshot), "New task name", "Write report", 5)
            })
            .unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(rendered.contains("BACKDROP"));
        assert!(rendered.contains("New task name"));
        assert!(rendered.contains("Write report"));
        assert!(rendered.contains("cancel"));
        for (width, height) in [(1, 1), (10, 3), (30, 6)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal
                .draw(|frame| {
                    draw_prompt(
                        frame,
                        None,
                        "History filter: date=YYYY-MM-DD, session=work|short|long",
                        "a very long input value that will need to scroll horizontally",
                        40,
                    )
                })
                .unwrap();
        }
    }

    #[test]
    fn every_icon_mode_theme_and_tiny_terminal_renders_without_panicking() {
        for mode in ["nerd-font", "unicode", "ascii"] {
            let _ = render(80, 24, Screen::Dashboard, |_, _, _, options| {
                options.icon_mode = Some(IconMode::parse(mode));
            });
        }
        for theme in pomotui::themes::names() {
            for screen in ALL_SCREENS {
                let _ = render(100, 30, screen, |_, _, _, options| options.theme = Some(theme));
            }
        }
        for (width, height) in [
            (1, 1),
            (8, 4),
            (24, 6),
            (40, 8),
            (59, 14),
            (60, 15),
            (93, 20),
            (94, 21),
            (200, 60),
        ] {
            for screen in ALL_SCREENS {
                let _ = render(width, height, screen, |_, _, _, _| {});
                let _ = render(width, height, screen, |status, tasks, history, options| {
                    status.running = true;
                    status.remaining_seconds = 4_000;
                    status.duration_seconds = 5_400;
                    status.task = None;
                    tasks.clear();
                    history.clear();
                    options.selected = 3;
                });
            }
            for configure in [
                (|_: &mut Status, _: &mut Vec<Task>, _: &mut Vec<SessionRecord>, o: &mut Options| {
                    o.zen = true
                }) as fn(&mut Status, &mut Vec<Task>, &mut Vec<SessionRecord>, &mut Options),
                |_, _, _, o| o.compact = true,
                |s, _, _, _| s.recovered = true,
                |_, _, _, o| o.history_detail = true,
            ] {
                let _ = render(width, height, Screen::Dashboard, configure);
                let _ = render(width, height, Screen::History, configure);
            }
        }
    }
}
