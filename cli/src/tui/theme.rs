//! Factory Floor palette & shared editorial chrome helpers for the Spine TUI.
//!
//! Mirrors the Spine Console's dark tokens (`Console.module.css`): white text and grey
//! hairlines, a single brand signal, the lab's light blue (`#9bcbff`), emerald
//! (`#22c55e`) for superhuman / serving success, a deeper blue (`#6fa8dc`) for baseline /
//! queued / attention, and rose (`#f43f5e`) for errors. Falls back cleanly to 256
//! colours when `COLORTERM` is not truecolor, and to unstyled `Reset` under `NO_COLOR`.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    /// Headings, primary figures, and what was typed.
    pub ink: Color,
    /// Secondary body copy slightly quieter than headings.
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
    /// Subtle blue tint beneath the curve below baseline.
    pub fill: Color,
    /// Soft emerald tint in the superhuman zone above baseline.
    pub fill_above: Color,
    /// Single brand signal, the lab's light blue: active learning, focus borders, prompt.
    pub accent: Color,
    /// Secondary metric series (selection score) in a muted steel grey.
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
            accent: Color::Indexed(32),
            green: Color::Indexed(29),
            amber: Color::Indexed(67),
            red: Color::Indexed(161),
            ..Self::mono()
        }
    }

    pub fn truecolor() -> Self {
        Self {
            ink: Color::Rgb(244, 246, 248),         // #f4f6f8
            secondary: Color::Rgb(205, 210, 215),   // #cdd2d7
            faint: Color::Rgb(154, 161, 168),       // #9aa1a8
            dim: Color::Rgb(108, 115, 122),         // #6c737a
            border: Color::Rgb(49, 54, 59),         // #31363b
            border_strong: Color::Rgb(86, 93, 100), // #565d64 (axis ticks & strong rules)
            track: Color::Rgb(36, 40, 44),          // #24282c
            fill: Color::Rgb(30, 52, 74),           // #1e344a (blue tint below baseline)
            fill_above: Color::Rgb(21, 72, 41), // #154829 (emerald tint above baseline, superhuman)
            accent: Color::Rgb(155, 203, 255),  // #9bcbff (the lab's light blue)
            orange: Color::Rgb(142, 153, 164),  // #8e99a4 (steel grey for secondary series)
            green: Color::Rgb(34, 197, 94),     // #22c55e (emerald)
            amber: Color::Rgb(111, 168, 220),   // #6fa8dc (deeper blue, apart from the accent)
            red: Color::Rgb(244, 63, 94),       // #f43f5e (rose)
            selected: Color::Rgb(29, 36, 43),   // #1d242b (visible selection)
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
            fill: Color::Indexed(17),
            fill_above: Color::Indexed(22),
            accent: Color::Indexed(153),
            orange: Color::Indexed(103),
            green: Color::Indexed(41),
            amber: Color::Indexed(74),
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
