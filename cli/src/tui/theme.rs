//! The colours: the console's dark palette where the terminal shows 24-bit colour, the
//! nearest of the 256 standard ones where it does not (Terminal.app among them).

use ratatui::style::{Color, Modifier, Style};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorDepth {
    Mono,
    Indexed,
    Truecolor,
}

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub depth: ColorDepth,
    /// Headings and what was typed.
    pub ink: Color,
    /// Secondary text: descriptions, hints, the mark.
    pub faint: Color,
    /// Tertiary text: placeholders, key names in the footer.
    pub dim: Color,
    /// Crisp subtle box borders.
    pub border: Color,
    /// Unfilled progress bar track.
    pub track: Color,
    /// Soft area-fill tint beneath chart curves.
    pub fill: Color,
    /// What is under way or chosen: the prompt, the progress bar, the chip.
    pub accent: Color,
    /// Secondary metric series (selection score).
    pub orange: Color,
    pub green: Color,
    pub amber: Color,
    pub red: Color,
    /// The row a list has chosen.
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
            depth: ColorDepth::Mono,
            ink: Color::Reset,
            faint: Color::Reset,
            dim: Color::Reset,
            border: Color::Reset,
            track: Color::Reset,
            fill: Color::Reset,
            accent: Color::Reset,
            orange: Color::Reset,
            green: Color::Reset,
            amber: Color::Reset,
            red: Color::Reset,
            selected: Color::Reset,
        }
    }

    pub fn truecolor() -> Self {
        Self {
            depth: ColorDepth::Truecolor,
            ink: Color::Rgb(237, 237, 237),
            faint: Color::Rgb(161, 161, 161),
            dim: Color::Rgb(112, 112, 112),
            border: Color::Rgb(78, 82, 90),
            track: Color::Rgb(56, 58, 64),
            fill: Color::Rgb(42, 72, 108),
            accent: Color::Rgb(82, 168, 255),
            orange: Color::Rgb(235, 130, 82),
            green: Color::Rgb(98, 192, 115),
            amber: Color::Rgb(255, 153, 10),
            red: Color::Rgb(255, 97, 102),
            selected: Color::Rgb(46, 46, 46),
        }
    }

    pub fn indexed() -> Self {
        Self {
            depth: ColorDepth::Indexed,
            ink: Color::Indexed(255),
            faint: Color::Indexed(247),
            dim: Color::Indexed(243),
            border: Color::Indexed(240),
            track: Color::Indexed(238),
            fill: Color::Indexed(24),
            accent: Color::Indexed(75),
            orange: Color::Indexed(209),
            green: Color::Indexed(71),
            amber: Color::Indexed(214),
            red: Color::Indexed(203),
            selected: Color::Indexed(236),
        }
    }

    pub fn fill(&self) -> Style {
        Style::new().fg(self.fill)
    }

    pub fn ink(&self) -> Style {
        Style::new().fg(self.ink)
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
}
