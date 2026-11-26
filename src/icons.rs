//! Terminal icon sets with Nerd Font, Unicode, and ASCII fallbacks.
//!
//! Every glyph used by the TUI is selected through this module so an unsupported font can
//! never leave the interface unreadable. ASCII mode contains only printable ASCII.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconMode {
    NerdFont,
    Unicode,
    Ascii,
}

impl IconMode {
    pub fn parse(value: &str) -> Self {
        match value.to_ascii_lowercase().as_str() {
            "nerd-font" | "nerd" => Self::NerdFont,
            "ascii" => Self::Ascii,
            _ => Self::Unicode,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::NerdFont => "nerd-font",
            Self::Unicode => "unicode",
            Self::Ascii => "ascii",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::NerdFont => Self::Ascii,
            Self::Ascii => Self::Unicode,
            Self::Unicode => Self::NerdFont,
        }
    }

    pub fn previous(self) -> Self {
        match self {
            Self::NerdFont => Self::Unicode,
            Self::Unicode => Self::Ascii,
            Self::Ascii => Self::NerdFont,
        }
    }
}

/// Glyphs shared by every screen. Fields are deliberately plain strings so the renderer can
/// concatenate them with terminal text; none of them contain control sequences.
#[derive(Debug, Clone, Copy)]
pub struct Icons {
    pub timer: &'static str,
    pub work: &'static str,
    pub short_break: &'static str,
    pub long_break: &'static str,
    pub tasks: &'static str,
    pub history: &'static str,
    pub statistics: &'static str,
    pub settings: &'static str,
    pub help: &'static str,
    pub clock: &'static str,
    pub focus: &'static str,
    pub streak: &'static str,
    pub goal: &'static str,
    pub check: &'static str,
    pub play: &'static str,
    pub pause: &'static str,
    pub dot: &'static str,
    pub dot_empty: &'static str,
    pub arrow: &'static str,
    pub bullet: &'static str,
    pub warning: &'static str,
    pub connection: &'static str,
    pub bar_full: &'static str,
    pub bar_empty: &'static str,
    pub big_block: &'static str,
}

const NERD: Icons = Icons {
    timer: "\u{f017}",
    work: "\u{f06e}",
    short_break: "\u{f0f4}",
    long_break: "\u{f236}",
    tasks: "\u{f0ae}",
    history: "\u{f1da}",
    statistics: "\u{f201}",
    settings: "\u{f013}",
    help: "\u{f059}",
    clock: "\u{f017}",
    focus: "\u{f06e}",
    streak: "\u{f06d}",
    goal: "\u{f140}",
    check: "\u{f00c}",
    play: "\u{f04b}",
    pause: "\u{f04c}",
    dot: "\u{f111}",
    dot_empty: "\u{f10c}",
    arrow: "\u{f054}",
    bullet: "\u{f0da}",
    warning: "\u{f071}",
    connection: "\u{f1eb}",
    bar_full: "█",
    bar_empty: "░",
    big_block: "█",
};

const UNICODE: Icons = Icons {
    timer: "◷",
    work: "◉",
    short_break: "☕",
    long_break: "☾",
    tasks: "☑",
    history: "↺",
    statistics: "▤",
    settings: "⚙",
    help: "?",
    clock: "◷",
    focus: "◎",
    streak: "✦",
    goal: "◈",
    check: "✓",
    play: "▶",
    pause: "Ⅱ",
    dot: "●",
    dot_empty: "○",
    arrow: "›",
    bullet: "•",
    warning: "⚠",
    connection: "●",
    bar_full: "█",
    bar_empty: "░",
    big_block: "█",
};

const ASCII: Icons = Icons {
    timer: "[T]",
    work: "[W]",
    short_break: "[b]",
    long_break: "[B]",
    tasks: "[L]",
    history: "[H]",
    statistics: "[#]",
    settings: "[/]",
    help: "[?]",
    clock: "[t]",
    focus: "[F]",
    streak: "[*]",
    goal: "[G]",
    check: "[x]",
    play: "[>]",
    pause: "||",
    dot: "*",
    dot_empty: ".",
    arrow: ">",
    bullet: "-",
    warning: "!",
    connection: "o",
    bar_full: "#",
    bar_empty: "-",
    big_block: "#",
};

pub fn get(mode: &str) -> Icons {
    match IconMode::parse(mode) {
        IconMode::NerdFont => NERD,
        IconMode::Unicode => UNICODE,
        IconMode::Ascii => ASCII,
    }
}

pub fn session(mode: &str, session: crate::SessionKind) -> &'static str {
    let icons = get(mode);
    match session {
        crate::SessionKind::Work => icons.work,
        crate::SessionKind::ShortBreak => icons.short_break,
        crate::SessionKind::LongBreak => icons.long_break,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_mode_has_non_empty_icons() {
        for mode in ["nerd-font", "unicode", "ascii"] {
            let icons = get(mode);
            for glyph in [
                icons.timer,
                icons.work,
                icons.short_break,
                icons.long_break,
                icons.tasks,
                icons.history,
                icons.statistics,
                icons.settings,
                icons.help,
                icons.check,
                icons.play,
                icons.pause,
                icons.dot,
                icons.dot_empty,
                icons.warning,
                icons.bar_full,
                icons.big_block,
            ] {
                assert!(!glyph.is_empty(), "{mode} contains an empty glyph");
            }
        }
    }

    #[test]
    fn ascii_mode_is_pure_ascii() {
        let icons = get("ascii");
        for glyph in [
            icons.timer,
            icons.work,
            icons.short_break,
            icons.long_break,
            icons.tasks,
            icons.history,
            icons.statistics,
            icons.settings,
            icons.help,
            icons.clock,
            icons.focus,
            icons.streak,
            icons.goal,
            icons.check,
            icons.play,
            icons.pause,
            icons.dot,
            icons.dot_empty,
            icons.arrow,
            icons.bullet,
            icons.warning,
            icons.connection,
            icons.bar_full,
            icons.bar_empty,
            icons.big_block,
        ] {
            assert!(glyph.is_ascii(), "non-ASCII glyph in ascii mode: {glyph:?}");
        }
    }

    #[test]
    fn icon_modes_cycle_without_getting_stuck() {
        let mut mode = IconMode::Unicode;
        for _ in 0..6 {
            mode = mode.next();
        }
        assert_eq!(mode, IconMode::Unicode);
        assert_eq!(IconMode::parse("nerd"), IconMode::NerdFont);
        assert_eq!(IconMode::parse("bogus"), IconMode::Unicode);
    }
}
