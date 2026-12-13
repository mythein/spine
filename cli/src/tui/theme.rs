//! The colours: the console's dark palette where the terminal shows 24-bit colour, the
//! nearest of the 256 standard ones where it does not (Terminal.app among them).

use ratatui::style::{Color, Modifier, Style};

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    /// Headings and what was typed.
    pub ink: Color,
    /// Secondary text: descriptions, hints, the mark.
    pub faint: Color,
    /// Tertiary text: borders, placeholders, key names in the footer.
    pub dim: Color,
    /// What is under way or chosen: the prompt, the progress bar, the chip.
    pub accent: Color,
    pub green: Color,
    pub amber: Color,
    pub red: Color,
    /// The row a list has chosen.
    pub selected: Color,
}

impl Theme {
    pub fn detect() -> Self {
        let deep = std::env::var("COLORTERM")
            .map(|value| matches!(value.to_ascii_lowercase().as_str(), "truecolor" | "24bit"))
            .unwrap_or(false);
        if deep {
            Self::truecolor()
        } else {
            Self::indexed()
        }
    }

    pub fn truecolor() -> Self {
        Self {
            ink: Color::Rgb(237, 237, 237),
            faint: Color::Rgb(161, 161, 161),
            dim: Color::Rgb(112, 112, 112),
            accent: Color::Rgb(82, 168, 255),
            green: Color::Rgb(98, 192, 115),
            amber: Color::Rgb(255, 153, 10),
            red: Color::Rgb(255, 97, 102),
            selected: Color::Rgb(46, 46, 46),
        }
    }

    pub fn indexed() -> Self {
        Self {
            ink: Color::Indexed(255),
            faint: Color::Indexed(247),
            dim: Color::Indexed(243),
            accent: Color::Indexed(75),
            green: Color::Indexed(71),
            amber: Color::Indexed(214),
            red: Color::Indexed(203),
            selected: Color::Indexed(236),
        }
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
    pub fn accent(&self) -> Style {
        Style::new().fg(self.accent)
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
