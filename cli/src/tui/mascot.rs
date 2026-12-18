//! Mythein's architectural half-block (`▀`, `▄`, `█`) pixel-art terminal companion.
//!
//! Renders square sub-pixels (1 column × 2 vertical half-blocks per terminal cell) in
//! Mythein's warm limestone / graphite / oxblood-amber palette, with state-aware halo
//! accents and subtle eye blink/gaze animations. Zero external crates.

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use super::theme::{ColorDepth, Theme};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MascotState {
    Idle,
    Learning,
    Serving,
    Celebrate,
    NeedsInput,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MascotSize {
    /// Compact 4-row × 10-col companion for Workspace Overview headers.
    Mini,
    /// Full 8-row × 18-col architectural companion for empty / welcome screens.
    Hero,
}

impl MascotSize {
    pub const fn cols(self) -> usize {
        match self {
            Self::Mini => 10,
            Self::Hero => 18,
        }
    }

    pub const fn rows(self) -> usize {
        match self {
            Self::Mini => 4,
            Self::Hero => 8,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    Empty,
    StoneHi,
    StoneMid,
    StoneLo,
    StoneDeep,
    Visor,
    VisorEdge,
    Eye,
    EyeSoft,
    Crown,
    CrownGlow,
    Trim,
}

struct Palette {
    stone_hi: Color,
    stone_mid: Color,
    stone_lo: Color,
    stone_deep: Color,
    visor: Color,
    visor_edge: Color,
    eye: Color,
    eye_soft: Color,
    crown: Color,
    crown_glow: Color,
    trim: Color,
}

impl Palette {
    fn for_state(state: MascotState, depth: ColorDepth, pulse: bool) -> Self {
        match depth {
            ColorDepth::Truecolor => {
                let (eye, eye_soft, crown, crown_glow, trim) = match state {
                    MascotState::Idle => (
                        Color::Rgb(245, 240, 230),
                        Color::Rgb(166, 160, 150),
                        Color::Rgb(196, 188, 174),
                        Color::Rgb(128, 122, 114),
                        Color::Rgb(154, 88, 74),
                    ),
                    MascotState::Learning => (
                        if pulse {
                            Color::Rgb(142, 208, 255)
                        } else {
                            Color::Rgb(108, 186, 255)
                        },
                        Color::Rgb(70, 126, 178),
                        if pulse {
                            Color::Rgb(240, 152, 76)
                        } else {
                            Color::Rgb(204, 96, 68)
                        },
                        Color::Rgb(142, 62, 46),
                        Color::Rgb(198, 92, 66),
                    ),
                    MascotState::Serving => (
                        Color::Rgb(144, 240, 172),
                        Color::Rgb(72, 158, 98),
                        if pulse {
                            Color::Rgb(116, 224, 146)
                        } else {
                            Color::Rgb(84, 196, 114)
                        },
                        Color::Rgb(46, 112, 66),
                        Color::Rgb(84, 182, 112),
                    ),
                    MascotState::Celebrate => (
                        Color::Rgb(255, 232, 148),
                        Color::Rgb(198, 158, 76),
                        if pulse {
                            Color::Rgb(255, 214, 92)
                        } else {
                            Color::Rgb(240, 178, 64)
                        },
                        Color::Rgb(158, 108, 42),
                        Color::Rgb(218, 156, 62),
                    ),
                    MascotState::NeedsInput => (
                        Color::Rgb(255, 204, 92),
                        Color::Rgb(176, 122, 44),
                        if pulse {
                            Color::Rgb(255, 174, 42)
                        } else {
                            Color::Rgb(226, 134, 24)
                        },
                        Color::Rgb(138, 82, 22),
                        Color::Rgb(220, 132, 34),
                    ),
                    MascotState::Error => (
                        Color::Rgb(255, 128, 132),
                        Color::Rgb(170, 68, 72),
                        Color::Rgb(230, 86, 92),
                        Color::Rgb(132, 46, 50),
                        Color::Rgb(196, 72, 76),
                    ),
                };
                Self {
                    stone_hi: Color::Rgb(226, 220, 208),
                    stone_mid: Color::Rgb(186, 179, 167),
                    stone_lo: Color::Rgb(132, 126, 116),
                    stone_deep: Color::Rgb(84, 80, 75),
                    visor: Color::Rgb(26, 29, 35),
                    visor_edge: Color::Rgb(46, 50, 58),
                    eye,
                    eye_soft,
                    crown,
                    crown_glow,
                    trim,
                }
            }
            ColorDepth::Indexed => {
                let (eye, eye_soft, crown, crown_glow, trim) = match state {
                    MascotState::Idle => (
                        Color::Indexed(255),
                        Color::Indexed(248),
                        Color::Indexed(251),
                        Color::Indexed(244),
                        Color::Indexed(131),
                    ),
                    MascotState::Learning => (
                        Color::Indexed(117),
                        Color::Indexed(68),
                        if pulse {
                            Color::Indexed(215)
                        } else {
                            Color::Indexed(167)
                        },
                        Color::Indexed(131),
                        Color::Indexed(167),
                    ),
                    MascotState::Serving => (
                        Color::Indexed(120),
                        Color::Indexed(71),
                        Color::Indexed(78),
                        Color::Indexed(29),
                        Color::Indexed(71),
                    ),
                    MascotState::Celebrate => (
                        Color::Indexed(222),
                        Color::Indexed(179),
                        Color::Indexed(221),
                        Color::Indexed(136),
                        Color::Indexed(178),
                    ),
                    MascotState::NeedsInput => (
                        Color::Indexed(221),
                        Color::Indexed(172),
                        Color::Indexed(214),
                        Color::Indexed(130),
                        Color::Indexed(208),
                    ),
                    MascotState::Error => (
                        Color::Indexed(210),
                        Color::Indexed(167),
                        Color::Indexed(203),
                        Color::Indexed(124),
                        Color::Indexed(167),
                    ),
                };
                Self {
                    stone_hi: Color::Indexed(253),
                    stone_mid: Color::Indexed(250),
                    stone_lo: Color::Indexed(245),
                    stone_deep: Color::Indexed(240),
                    visor: Color::Indexed(234),
                    visor_edge: Color::Indexed(237),
                    eye,
                    eye_soft,
                    crown,
                    crown_glow,
                    trim,
                }
            }
            ColorDepth::Mono => Self {
                stone_hi: Color::Reset,
                stone_mid: Color::Reset,
                stone_lo: Color::Reset,
                stone_deep: Color::Reset,
                visor: Color::Reset,
                visor_edge: Color::Reset,
                eye: Color::Reset,
                eye_soft: Color::Reset,
                crown: Color::Reset,
                crown_glow: Color::Reset,
                trim: Color::Reset,
            },
        }
    }

    fn color(&self, tone: Tone) -> Option<Color> {
        match tone {
            Tone::Empty => None,
            Tone::StoneHi => Some(self.stone_hi),
            Tone::StoneMid => Some(self.stone_mid),
            Tone::StoneLo => Some(self.stone_lo),
            Tone::StoneDeep => Some(self.stone_deep),
            Tone::Visor => Some(self.visor),
            Tone::VisorEdge => Some(self.visor_edge),
            Tone::Eye => Some(self.eye),
            Tone::EyeSoft => Some(self.eye_soft),
            Tone::Crown => Some(self.crown),
            Tone::CrownGlow => Some(self.crown_glow),
            Tone::Trim => Some(self.trim),
        }
    }
}

/// Convert wall-clock uptime into a smooth, deterministic animation frame index (~4 Hz).
pub fn anim_tick(born: std::time::Instant) -> usize {
    (born.elapsed().as_millis() / 240) as usize
}

/// Render the Mythein half-block mascot as ready-to-draw `ratatui` lines.
pub fn render(
    state: MascotState,
    size: MascotSize,
    tick: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let grid = match size {
        MascotSize::Mini => build_mini_grid(state, tick),
        MascotSize::Hero => build_hero_grid(state, tick),
    };
    if theme.depth == ColorDepth::Mono {
        return encode_mono(&grid);
    }
    let pulse = (tick / 2).is_multiple_of(2);
    let palette = Palette::for_state(state, theme.depth, pulse);
    encode_half_blocks(&grid, &palette)
}

fn build_mini_grid(state: MascotState, tick: usize) -> Vec<Vec<Tone>> {
    // 10 wide × 8 tall pixels -> 10 cols × 4 terminal rows.
    const W: usize = 10;
    const H: usize = 8;
    let mut g = vec![vec![Tone::Empty; W]; H];

    let blink = tick % 20 == 19 && !matches!(state, MascotState::Error | MascotState::NeedsInput);
    let gaze: isize = match state {
        MascotState::Learning => match (tick / 4) % 4 {
            1 => 1,
            3 => -1,
            _ => 0,
        },
        _ => 0,
    };

    // Row 0: geometric aperture beacon
    g[0][4] = Tone::Crown;
    g[0][5] = Tone::Crown;
    if matches!(state, MascotState::Celebrate | MascotState::Serving) && tick.is_multiple_of(2) {
        g[0][3] = Tone::CrownGlow;
        g[0][6] = Tone::CrownGlow;
    }

    // Row 1: top bevel highlight
    g[1][2..=6].fill(Tone::StoneHi);
    g[1][7] = Tone::StoneMid;

    // Row 2: forehead
    g[2][1] = Tone::StoneHi;
    g[2][2..7].fill(Tone::StoneMid);
    g[2][7] = Tone::StoneLo;
    g[2][8] = Tone::StoneDeep;

    // Rows 3..5: recessed graphite visor + outer stone cheeks
    for (offset, row) in g[3..=5].iter_mut().enumerate() {
        row[1] = if offset == 0 {
            Tone::StoneMid
        } else {
            Tone::StoneLo
        };
        row[8] = Tone::StoneDeep;
        row[2..8].fill(Tone::Visor);
    }

    // Eyes inside visor (row 4, shifted slightly when learning)
    let left_x = (3isize + gaze).clamp(2, 4) as usize;
    let right_x = (6isize + gaze).clamp(5, 7) as usize;
    if blink {
        g[4][left_x] = Tone::EyeSoft;
        g[4][right_x] = Tone::EyeSoft;
    } else if state == MascotState::Celebrate {
        g[3][left_x] = Tone::Eye;
        g[3][right_x] = Tone::Eye;
        g[4][left_x] = Tone::EyeSoft;
        g[4][right_x] = Tone::EyeSoft;
    } else if state == MascotState::Error {
        g[4][3] = Tone::Eye;
        g[4][4] = Tone::EyeSoft;
        g[4][5] = Tone::EyeSoft;
        g[4][6] = Tone::Eye;
    } else {
        g[4][left_x] = Tone::Eye;
        g[4][right_x] = Tone::Eye;
    }

    // Row 6: chamfered chin with subtle accent trim
    g[6][2] = Tone::StoneLo;
    g[6][3] = Tone::StoneMid;
    g[6][4] = Tone::Trim;
    g[6][5] = Tone::Trim;
    g[6][6] = Tone::StoneLo;
    g[6][7] = Tone::StoneDeep;

    // Row 7: grounded twin plinth feet
    g[7][3] = Tone::StoneDeep;
    g[7][6] = Tone::StoneDeep;

    g
}

fn build_hero_grid(state: MascotState, tick: usize) -> Vec<Vec<Tone>> {
    // 18 wide × 16 tall pixels -> 18 cols × 8 terminal rows.
    const W: usize = 18;
    const H: usize = 16;
    let mut g = vec![vec![Tone::Empty; W]; H];

    let blink = tick % 22 == 21 && !matches!(state, MascotState::Error | MascotState::NeedsInput);
    let gaze: isize = match state {
        MascotState::Learning => match (tick / 4) % 4 {
            1 => 1,
            3 => -1,
            _ => 0,
        },
        MascotState::Idle => match (tick / 8) % 4 {
            1 => 1,
            3 => -1,
            _ => 0,
        },
        _ => 0,
    };

    // Rows 0..2: architectural halo crown
    g[0][8] = Tone::CrownGlow;
    g[0][9] = Tone::CrownGlow;
    g[1][7] = Tone::CrownGlow;
    g[1][8] = Tone::Crown;
    g[1][9] = Tone::Crown;
    g[1][10] = Tone::CrownGlow;
    g[2][8] = Tone::Crown;
    g[2][9] = Tone::Crown;

    if state == MascotState::Celebrate {
        let off = usize::from(tick.is_multiple_of(2));
        g[1 + off][2] = Tone::Crown;
        g[2 - off][15] = Tone::Crown;
    } else if state == MascotState::NeedsInput && tick.is_multiple_of(2) {
        g[1][13] = Tone::Crown;
        g[2][13] = Tone::CrownGlow;
    }

    // Row 3: top limestone bevel
    g[3][4..=11].fill(Tone::StoneHi);
    g[3][12..14].fill(Tone::StoneMid);

    // Row 4: rounded shoulder crown
    g[4][3] = Tone::StoneHi;
    g[4][4] = Tone::StoneHi;
    g[4][5..12].fill(Tone::StoneMid);
    g[4][12] = Tone::StoneLo;
    g[4][13] = Tone::StoneLo;
    g[4][14] = Tone::StoneDeep;

    // Row 5: forehead
    g[5][2] = Tone::StoneHi;
    g[5][3] = Tone::StoneMid;
    g[5][4..13].fill(Tone::StoneMid);
    g[5][13] = Tone::StoneLo;
    g[5][14] = Tone::StoneLo;
    g[5][15] = Tone::StoneDeep;

    // Rows 6..9: recessed graphite visor cavity
    for (offset, row) in g[6..=9].iter_mut().enumerate() {
        let y = 6 + offset;
        row[2] = if y <= 7 {
            Tone::StoneHi
        } else {
            Tone::StoneMid
        };
        row[3] = Tone::StoneMid;
        row[14] = Tone::StoneLo;
        row[15] = Tone::StoneDeep;
        if y == 6 || y == 9 {
            row[4..14].fill(Tone::VisorEdge);
        } else {
            row[4..14].fill(Tone::Visor);
        }
    }

    // Eyes (2×2 luminous glyphs inside rows 7..8, cols 5..12)
    let lx = (6isize + gaze).clamp(5, 7) as usize;
    let rx = (10isize + gaze).clamp(9, 11) as usize;
    if blink {
        g[8][lx] = Tone::EyeSoft;
        g[8][lx + 1] = Tone::EyeSoft;
        g[8][rx] = Tone::EyeSoft;
        g[8][rx + 1] = Tone::EyeSoft;
    } else if state == MascotState::Celebrate {
        // Happy upward arches
        g[7][lx] = Tone::Eye;
        g[7][lx + 1] = Tone::Eye;
        g[8][lx] = Tone::EyeSoft;
        g[7][rx] = Tone::Eye;
        g[7][rx + 1] = Tone::Eye;
        g[8][rx + 1] = Tone::EyeSoft;
    } else if state == MascotState::Error {
        g[7][6] = Tone::Eye;
        g[8][7] = Tone::Eye;
        g[7][11] = Tone::Eye;
        g[8][10] = Tone::Eye;
    } else {
        g[7][lx] = Tone::Eye;
        g[7][lx + 1] = Tone::Eye;
        g[8][lx] = Tone::Eye;
        g[8][lx + 1] = Tone::EyeSoft;

        g[7][rx] = Tone::Eye;
        g[7][rx + 1] = Tone::Eye;
        g[8][rx] = Tone::Eye;
        g[8][rx + 1] = Tone::EyeSoft;
    }

    // Row 10: lower cheeks
    g[10][2] = Tone::StoneMid;
    g[10][3..13].fill(Tone::StoneMid);
    g[10][13] = Tone::StoneLo;
    g[10][14] = Tone::StoneLo;
    g[10][15] = Tone::StoneDeep;

    // Row 11: limestone body with signature state trim bar
    g[11][3] = Tone::StoneLo;
    g[11][4..7].fill(Tone::StoneMid);
    g[11][7..11].fill(Tone::Trim);
    g[11][11..14].fill(Tone::StoneLo);
    g[11][14] = Tone::StoneDeep;

    // Row 12: chamfered lower body
    g[12][4] = Tone::StoneLo;
    g[12][5..12].fill(Tone::StoneLo);
    g[12][12] = Tone::StoneDeep;
    g[12][13] = Tone::StoneDeep;

    // Row 13: base bevel
    g[13][5..13].fill(Tone::StoneDeep);

    // Row 14: twin plinth feet
    g[14][5] = Tone::StoneDeep;
    g[14][6] = Tone::StoneDeep;
    g[14][11] = Tone::StoneDeep;
    g[14][12] = Tone::StoneDeep;

    g
}

fn encode_half_blocks(grid: &[Vec<Tone>], palette: &Palette) -> Vec<Line<'static>> {
    let h = grid.len();
    let w = grid.first().map_or(0, Vec::len);
    let mut lines = Vec::with_capacity(h.div_ceil(2));

    for row_pair in (0..h).step_by(2) {
        let top_row = &grid[row_pair];
        let bot_row = grid.get(row_pair + 1);
        let mut spans: Vec<Span<'static>> = Vec::new();
        let mut cur_style: Option<Style> = None;
        let mut buf = String::new();

        for x in 0..w {
            let top = palette.color(top_row[x]);
            let bot = bot_row.and_then(|r| palette.color(r[x]));
            let (ch, style) = match (top, bot) {
                (None, None) => (' ', Style::new()),
                (Some(t), None) => ('▀', Style::new().fg(t)),
                (None, Some(b)) => ('▄', Style::new().fg(b)),
                (Some(t), Some(b)) if t == b => ('█', Style::new().fg(t)),
                (Some(t), Some(b)) => ('▀', Style::new().fg(t).bg(b)),
            };
            if cur_style == Some(style) {
                buf.push(ch);
            } else {
                if !buf.is_empty() {
                    spans.push(Span::styled(
                        std::mem::take(&mut buf),
                        cur_style.unwrap_or_default(),
                    ));
                }
                cur_style = Some(style);
                buf.push(ch);
            }
        }
        if !buf.is_empty() {
            spans.push(Span::styled(buf, cur_style.unwrap_or_default()));
        }
        lines.push(Line::from(spans));
    }

    lines
}

fn encode_mono(grid: &[Vec<Tone>]) -> Vec<Line<'static>> {
    let h = grid.len();
    let w = grid.first().map_or(0, Vec::len);
    let mut lines = Vec::with_capacity(h.div_ceil(2));

    let solid = |tone: Tone| !matches!(tone, Tone::Empty | Tone::Visor | Tone::VisorEdge);

    for row_pair in (0..h).step_by(2) {
        let top_row = &grid[row_pair];
        let bot_row = grid.get(row_pair + 1);
        let mut row = String::with_capacity(w);
        for x in 0..w {
            let t = top_row[x];
            let b = bot_row.map_or(Tone::Empty, |r| r[x]);
            let ch = match (t, b) {
                (Tone::Eye, _) | (_, Tone::Eye) => '●',
                (t, b) if solid(t) && solid(b) => '█',
                (t, _) if solid(t) => '▀',
                (_, b) if solid(b) => '▄',
                (Tone::Visor | Tone::VisorEdge, Tone::Visor | Tone::VisorEdge) => '░',
                _ => ' ',
            };
            row.push(ch);
        }
        lines.push(Line::raw(row));
    }

    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    #[test]
    fn mini_and_hero_render_exact_dimensions_across_all_states_and_themes() {
        let states = [
            MascotState::Idle,
            MascotState::Learning,
            MascotState::Serving,
            MascotState::Celebrate,
            MascotState::NeedsInput,
            MascotState::Error,
        ];
        let themes = [Theme::truecolor(), Theme::indexed(), Theme::mono()];
        for state in states {
            for theme in &themes {
                for size in [MascotSize::Mini, MascotSize::Hero] {
                    for tick in [0, 4, 19, 21] {
                        let lines = render(state, size, tick, theme);
                        assert_eq!(lines.len(), size.rows());
                        for line in &lines {
                            let text: String =
                                line.spans.iter().map(|s| s.content.as_ref()).collect();
                            assert_eq!(UnicodeWidthStr::width(text.as_str()), size.cols());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn mascot_uses_crisp_half_blocks_not_braille() {
        let lines = render(
            MascotState::Serving,
            MascotSize::Hero,
            0,
            &Theme::truecolor(),
        );
        let all: String = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.as_ref()))
            .collect();
        assert!(all.contains('▀') || all.contains('▄') || all.contains('█'));
        assert!(!all.chars().any(|c| ('\u{2800}'..='\u{28FF}').contains(&c)));
    }
}
