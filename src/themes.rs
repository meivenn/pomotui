//! Built-in terminal palettes used by the dashboard.
use ratatui::style::Color;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub name: &'static str,
    pub background: Color,
    pub foreground: Color,
    pub accent: Color,
    pub border: Color,
    pub success: Color,
    pub warning: Color,
    pub error: Color,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomPalette {
    pub background: String,
    pub foreground: String,
    pub accent: String,
    pub border: String,
    pub success: String,
    pub warning: String,
    pub error: String,
}
impl Default for CustomPalette {
    fn default() -> Self {
        Self {
            background: "#1e1e2e".into(),
            foreground: "#cdd6f4".into(),
            accent: "#cba6f7".into(),
            border: "#585b70".into(),
            success: "#a6e3a1".into(),
            warning: "#f9e2af".into(),
            error: "#f38ba8".into(),
        }
    }
}
impl CustomPalette {
    pub fn validate(&self) -> anyhow::Result<()> {
        for color in [
            &self.background,
            &self.foreground,
            &self.accent,
            &self.border,
            &self.success,
            &self.warning,
            &self.error,
        ] {
            anyhow::ensure!(
                parse_color(color).is_some(),
                "custom theme colors must be six-digit hex values such as #aabbcc"
            );
        }
        Ok(())
    }
}

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::Rgb(r, g, b)
}
pub const ALL: [Theme; 12] = [
    Theme {
        name: "dracula",
        background: rgb(40, 42, 54),
        foreground: rgb(248, 248, 242),
        accent: rgb(189, 147, 249),
        border: rgb(98, 114, 164),
        success: rgb(80, 250, 123),
        warning: rgb(241, 250, 140),
        error: rgb(255, 85, 85),
    },
    Theme {
        name: "catppuccin-mocha",
        background: rgb(30, 30, 46),
        foreground: rgb(205, 214, 244),
        accent: rgb(203, 166, 247),
        border: rgb(88, 91, 112),
        success: rgb(166, 227, 161),
        warning: rgb(249, 226, 175),
        error: rgb(243, 139, 168),
    },
    Theme {
        name: "catppuccin-macchiato",
        background: rgb(36, 39, 58),
        foreground: rgb(202, 211, 245),
        accent: rgb(198, 160, 246),
        border: rgb(91, 96, 120),
        success: rgb(166, 218, 149),
        warning: rgb(238, 212, 159),
        error: rgb(237, 135, 150),
    },
    Theme {
        name: "nord",
        background: rgb(46, 52, 64),
        foreground: rgb(216, 222, 233),
        accent: rgb(136, 192, 208),
        border: rgb(76, 86, 106),
        success: rgb(163, 190, 140),
        warning: rgb(235, 203, 139),
        error: rgb(191, 97, 106),
    },
    Theme {
        name: "tokyo-night",
        background: rgb(26, 27, 38),
        foreground: rgb(192, 202, 245),
        accent: rgb(122, 162, 247),
        border: rgb(65, 72, 104),
        success: rgb(158, 206, 106),
        warning: rgb(224, 175, 104),
        error: rgb(247, 118, 142),
    },
    Theme {
        name: "gruvbox-dark",
        background: rgb(40, 40, 40),
        foreground: rgb(235, 219, 178),
        accent: rgb(250, 189, 47),
        border: rgb(102, 92, 84),
        success: rgb(184, 187, 38),
        warning: rgb(250, 189, 47),
        error: rgb(251, 73, 52),
    },
    Theme {
        name: "gruvbox-light",
        background: rgb(251, 241, 199),
        foreground: rgb(60, 56, 54),
        accent: rgb(181, 118, 20),
        border: rgb(189, 174, 147),
        success: rgb(121, 116, 14),
        warning: rgb(181, 118, 20),
        error: rgb(157, 0, 6),
    },
    Theme {
        name: "one-dark",
        background: rgb(40, 44, 52),
        foreground: rgb(171, 178, 191),
        accent: rgb(97, 175, 239),
        border: rgb(76, 82, 99),
        success: rgb(152, 195, 121),
        warning: rgb(229, 192, 123),
        error: rgb(224, 108, 117),
    },
    Theme {
        name: "solarized-dark",
        background: rgb(0, 43, 54),
        foreground: rgb(131, 148, 150),
        accent: rgb(38, 139, 210),
        border: rgb(88, 110, 117),
        success: rgb(133, 153, 0),
        warning: rgb(181, 137, 0),
        error: rgb(220, 50, 47),
    },
    Theme {
        name: "solarized-light",
        background: rgb(253, 246, 227),
        foreground: rgb(101, 123, 131),
        accent: rgb(38, 139, 210),
        border: rgb(147, 161, 161),
        success: rgb(133, 153, 0),
        warning: rgb(181, 137, 0),
        error: rgb(220, 50, 47),
    },
    Theme {
        name: "default-dark",
        background: Color::Black,
        foreground: Color::Gray,
        accent: Color::Cyan,
        border: Color::DarkGray,
        success: Color::Green,
        warning: Color::Yellow,
        error: Color::Red,
    },
    Theme {
        name: "default-light",
        background: Color::White,
        foreground: Color::Black,
        accent: Color::Blue,
        border: Color::Gray,
        success: Color::Green,
        warning: Color::Yellow,
        error: Color::Red,
    },
];
pub fn get(name: &str) -> Theme {
    ALL.iter()
        .copied()
        .find(|t| t.name.eq_ignore_ascii_case(name))
        .unwrap_or(ALL[1])
}
pub fn with_custom(name: &str, palette: &CustomPalette) -> Theme {
    if !name.eq_ignore_ascii_case("custom") {
        return get(name);
    }
    let base = get("custom");
    Theme {
        name: "custom",
        background: parse_color(&palette.background).unwrap_or(base.background),
        foreground: parse_color(&palette.foreground).unwrap_or(base.foreground),
        accent: parse_color(&palette.accent).unwrap_or(base.accent),
        border: parse_color(&palette.border).unwrap_or(base.border),
        success: parse_color(&palette.success).unwrap_or(base.success),
        warning: parse_color(&palette.warning).unwrap_or(base.warning),
        error: parse_color(&palette.error).unwrap_or(base.error),
    }
}
fn parse_color(value: &str) -> Option<Color> {
    let value = value.strip_prefix('#').unwrap_or(value);
    if value.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&value[0..2], 16).ok()?;
    let g = u8::from_str_radix(&value[2..4], 16).ok()?;
    let b = u8::from_str_radix(&value[4..6], 16).ok()?;
    Some(Color::Rgb(r, g, b))
}
pub fn names() -> impl Iterator<Item = &'static str> {
    ALL.iter().map(|t| t.name)
}
pub fn valid_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("custom")
        || ALL
            .iter()
            .any(|theme| theme.name.eq_ignore_ascii_case(name))
}
pub fn next(name: &str) -> Theme {
    let index = ALL
        .iter()
        .position(|t| t.name.eq_ignore_ascii_case(name))
        .unwrap_or(0);
    ALL[(index + 1) % ALL.len()]
}
pub fn previous(name: &str) -> Theme {
    let index = ALL
        .iter()
        .position(|t| t.name.eq_ignore_ascii_case(name))
        .unwrap_or(0);
    ALL[(index + ALL.len() - 1) % ALL.len()]
}
