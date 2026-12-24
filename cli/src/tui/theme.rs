//! Factory Floor palette & shared editorial chrome helpers for the Spine TUI.
//!
//! Mirrors Mythein Web Console's dark tokens (`Console.module.css`): cream text and maroon
//! hairlines, a single brand signal, the lab's sun yellow (`#ffc02e`), emerald
//! (`#22c55e`) for superhuman / serving success, orange (`#ff8f45`) for baseline /
//! queued / attention, and rose (`#f43f5e`) for errors. Falls back cleanly to 256
//! colours when `COLORTERM` is not truecolor, and to unstyled `Reset` under `NO_COLOR`.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    /// Headings, primary figures, and what was typed.
    pub ink: Color,
    /// Secondary body copy slightly quieter than ivory headings.
    pub secondary: Color,
    /// Muted labels, hints, and supporting descriptions.
    pub faint: Color,
    /// Tertiary text: placeholders, brackets, inactive ticks, key names.
    pub dim: Color,
    /// Crisp 1px hairline box borders.
    pub border: Color,
    /// Slightly lifted hairline for axis rules, registration ticks, and dividers.
    pub border_strong: Color,
    /// Unfilled progress bar track and subtle background gridlines.
    pub track: Color,
    /// Subtle yellow tint beneath the curve below baseline.
    pub fill: Color,
    /// Soft emerald tint in the superhuman zone above baseline.
    pub fill_above: Color,
    /// Single brand signal, the lab's yellow: active learning, focus borders, prompt.
    pub accent: Color,
    /// Secondary metric series (selection score) in muted warm sandstone.
    pub orange: Color,
    /// Superhuman zone, live serving, peak markers, verified states.
    pub green: Color,
    /// Baseline reference, queued work, needs-input attention.
    pub amber: Color,
    /// Errors and stopped failures.
    pub red: Color,
    /// Elevated row background for focused selection.
    pub selected: Color,
}

impl Theme {
    pub fn detect() -> Self {
        if std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
            return Self::mono();
        }
        let deep = std::env::var("COLORTERM")
            .map(|value| matches!(value.to_ascii_lowercase().as_str(), "truecolor" | "24bit"))
            .unwrap_or(false);
        if deep {
            Self::truecolor()
        } else {
            Self::indexed()
        }
    }

    pub fn mono() -> Self {
        Self {
            ink: Color::Reset,
            secondary: Color::Reset,
            faint: Color::Reset,
            dim: Color::Reset,
            border: Color::Reset,
            border_strong: Color::Reset,
            track: Color::Reset,
            fill: Color::Reset,
            fill_above: Color::Reset,
            accent: Color::Reset,
            orange: Color::Reset,
            green: Color::Reset,
            amber: Color::Reset,
            red: Color::Reset,
            selected: Color::Reset,
        }
    }

    /// For commands that print and end: the terminal's own ink, and colours that can be read
    /// on a light ground as well as a dark one, since the command does not draw the ground.
    pub fn printed() -> Self {
        Self {
            faint: Color::Indexed(244),
            dim: Color::Indexed(244),
            border: Color::Indexed(244),
            border_strong: Color::Indexed(244),
            track: Color::Indexed(244),
            accent: Color::Indexed(166),
            green: Color::Indexed(29),
            amber: Color::Indexed(136),
            red: Color::Indexed(161),
            ..Self::mono()
        }
    }

    pub fn truecolor() -> Self {
        Self {
            ink: Color::Rgb(255, 244, 222),         // #fff4de
            secondary: Color::Rgb(228, 207, 174),   // #e4cfae
            faint: Color::Rgb(184, 154, 134),       // #b89a86
            dim: Color::Rgb(134, 105, 93),          // #86695d
            border: Color::Rgb(80, 45, 47),         // #502d2f
            border_strong: Color::Rgb(128, 82, 77), // #80524d (axis ticks & strong rules)
            track: Color::Rgb(60, 29, 32),          // #3c1d20
            fill: Color::Rgb(80, 53, 16),           // #503510 (sun tint below baseline)
            fill_above: Color::Rgb(21, 72, 41), // #154829 (emerald tint above baseline, superhuman)
            accent: Color::Rgb(255, 192, 46),   // #ffc02e (the lab's yellow)
            orange: Color::Rgb(201, 151, 120),  // #c99778 (muted sandstone for secondary series)
            green: Color::Rgb(34, 197, 94),     // #22c55e (emerald)
            amber: Color::Rgb(255, 143, 69),    // #ff8f45 (orange, apart from the yellow)
            red: Color::Rgb(244, 63, 94),       // #f43f5e (rose)
            selected: Color::Rgb(58, 22, 27),   // #3a161b (visible selection)
        }
    }

    pub fn indexed() -> Self {
        Self {
            ink: Color::Indexed(255),
            secondary: Color::Indexed(252),
            faint: Color::Indexed(246),
            dim: Color::Indexed(241),
            border: Color::Indexed(238),
            border_strong: Color::Indexed(242),
            track: Color::Indexed(236),
            fill: Color::Indexed(52),
            fill_above: Color::Indexed(22),
            accent: Color::Indexed(214),
            orange: Color::Indexed(137),
            green: Color::Indexed(41),
            amber: Color::Indexed(208),
            red: Color::Indexed(204),
            selected: Color::Indexed(235),
        }
    }

    pub fn fill(&self) -> Style {
        Style::new().fg(self.fill)
    }
    pub fn fill_above(&self) -> Style {
        Style::new().fg(self.fill_above)
    }
    pub fn ink(&self) -> Style {
        Style::new().fg(self.ink)
    }
    pub fn secondary(&self) -> Style {
        Style::new().fg(self.secondary)
    }
    pub fn bold(&self) -> Style {
        Style::new().fg(self.ink).add_modifier(Modifier::BOLD)
    }
    pub fn faint(&self) -> Style {
        Style::new().fg(self.faint)
    }
    pub fn dim(&self) -> Style {
        Style::new().fg(self.dim)
    }
    pub fn border(&self) -> Style {
        Style::new().fg(self.border)
    }
    pub fn border_strong(&self) -> Style {
        Style::new().fg(self.border_strong)
    }
    pub fn track(&self) -> Style {
        Style::new().fg(self.track)
    }
    pub fn accent(&self) -> Style {
        Style::new().fg(self.accent)
    }
    pub fn orange(&self) -> Style {
        Style::new().fg(self.orange)
    }
    pub fn green(&self) -> Style {
        Style::new().fg(self.green)
    }
    pub fn amber(&self) -> Style {
        Style::new().fg(self.amber)
    }
    pub fn red(&self) -> Style {
        Style::new().fg(self.red)
    }

    /// Bracketed uppercase mono eyebrow used as section & panel titles: `[ LABEL ]`.
    pub fn eyebrow(&self, label: &str, active: bool) -> Line<'static> {
        let text_style = if active { self.bold() } else { self.faint() };
        Line::from(vec![
            Span::styled(" [ ", self.dim()),
            Span::styled(label.to_ascii_uppercase(), text_style),
            Span::styled(" ] ", self.dim()),
        ])
    }

    /// Bracketed uppercase status pill with square signal dot: `[ ▪ LABEL ]`.
    pub fn status_chip(&self, glyph: &str, label: &str, tone: Style) -> Vec<Span<'static>> {
        vec![
            Span::styled("[ ", self.dim()),
            Span::styled(format!("{glyph} "), tone),
            Span::styled(
                label.to_ascii_uppercase(),
                tone.add_modifier(Modifier::BOLD),
            ),
            Span::styled(" ]", self.dim()),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Relative luminance of one of the 216 cube colours or the 24 greys.
    fn luminance(colour: Color) -> f64 {
        let Color::Indexed(n) = colour else {
            panic!("{colour:?}")
        };
        let n = f64::from(n);
        let parts = if n >= 232.0 {
            [8.0 + (n - 232.0) * 10.0; 3]
        } else {
            let n = n - 16.0;
            [(n / 36.0).floor(), (n / 6.0).floor() % 6.0, n % 6.0].map(|step| {
                if step == 0.0 {
                    0.0
                } else {
                    55.0 + step * 40.0
                }
            })
        };
        let [r, g, b] = parts.map(|part| {
            let part = part / 255.0;
            if part <= 0.040_45 {
                part / 12.92
            } else {
                ((part + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    #[test]
    fn printed_colours_read_on_a_light_and_a_dark_ground() {
        let theme = Theme::printed();
        for colour in [
            theme.faint,
            theme.accent,
            theme.green,
            theme.amber,
            theme.red,
        ] {
            let own = luminance(colour);
            assert!(1.05 / (own + 0.05) >= 3.0, "{colour:?} on white");
            assert!((own + 0.05) / 0.05 >= 3.0, "{colour:?} on black");
        }
        assert_eq!(theme.ink, Color::Reset);
    }
}
