//! The board: the pieces every screen's dashboard is built from, as on the web console.
//!
//! - [`grid`] is one joined box of figures (label, value, note), the cells sharing their lines;
//! - [`spark`] is a small column chart for a figure's corner;
//! - [`mix`] shows how many experiences stand at each step, as one bar and in words;
//! - [`window`] keeps the chosen row of a long list in sight.
//!
//! Everything is made as lines, so a frame, the transcript and a plain command print the same.

use std::ops::Range;

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};
use ratatui::Frame;
use serde_json::Value;

use super::theme::Theme;
use super::view::{clip, fill, width};

const SPARKS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// One cell of the grid.
#[derive(Debug, Clone)]
pub struct Figure {
    label: String,
    value: Vec<Span<'static>>,
    note: String,
    days: Vec<u64>,
    alert: bool,
    /// Where room is short the highest goes first; 0 always stays.
    rank: u8,
}

impl Figure {
    pub fn new(label: &str, value: impl Into<String>, style: Style) -> Self {
        Self::of(
            label,
            vec![Span::styled(
                value.into(),
                style.add_modifier(Modifier::BOLD),
            )],
        )
    }

    /// A value made of several parts, such as `3.32 @ 52`.
    pub fn of(label: &str, value: Vec<Span<'static>>) -> Self {
        Self {
            label: label.to_ascii_uppercase(),
            value,
            note: String::new(),
            days: Vec::new(),
            alert: false,
            rank: 0,
        }
    }

    pub fn note(mut self, note: impl Into<String>) -> Self {
        self.note = note.into();
        self
    }

    /// Figures by day, oldest first, drawn beside the value where they fit.
    pub fn days(mut self, days: Vec<u64>) -> Self {
        self.days = days;
        self
    }

    /// Lifts the cell from the others: something waits for the person.
    pub fn alert(mut self, alert: bool) -> Self {
        self.alert = alert;
        self
    }

    pub fn rank(mut self, rank: u8) -> Self {
        self.rank = rank;
        self
    }

    fn value_width(&self) -> usize {
        self.value.iter().map(|s| width(&s.content)).sum()
    }

    /// The cell's room with a space on both sides, so that the label and the value are whole.
    fn need(&self) -> usize {
        width(&self.label).max(self.value_width()) + 2
    }

    /// The same with the whole note too, where notes are shown.
    fn wish(&self, rows: Rows) -> usize {
        match rows {
            Rows::Full => self.need().max(width(&self.note) + 2),
            Rows::Short => self.need(),
        }
    }
}

/// How much of each figure is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rows {
    /// Label and value: four lines with the box.
    Short,
    /// Label, value and note: five lines with the box.
    Full,
}

/// Whether every figure can be shown in `room`, none dropped and nothing cut.
pub fn fits(figures: &[Figure], room: usize) -> bool {
    let wishes: usize = figures.iter().map(|f| f.wish(Rows::Full)).sum();
    wishes + figures.len() < room
}

/// What the top line of the grid joins to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Top {
    Closed,
    /// The foot of a card; with the column of the line that comes down to it, if any.
    Under(Option<usize>),
}

/// Widths of the cells that fit `room`, dropping figures of the highest rank until they do.
/// Equal cells come first, then cells as wide as what they hold; a note gives way to both.
fn fit(figures: &[Figure], room: usize, rows: Rows) -> (Vec<&Figure>, Vec<usize>) {
    let mut shown: Vec<&Figure> = figures.iter().collect();
    loop {
        let count = shown.len();
        if count == 0 {
            return (shown, Vec::new());
        }
        let inside = room.saturating_sub(count + 1);
        let even = inside / count;
        let wishes: Vec<usize> = shown.iter().map(|f| f.wish(rows)).collect();
        let needs: Vec<usize> = shown.iter().map(|f| f.need()).collect();
        for wanted in [wishes, needs] {
            let total: usize = wanted.iter().sum();
            let base = if wanted.iter().all(|w| *w <= even) {
                vec![even; count]
            } else if total <= inside {
                wanted
            } else {
                continue;
            };
            let spare = inside - base.iter().sum::<usize>();
            let mut widths: Vec<usize> = base.iter().map(|w| w + spare / count).collect();
            // What does not share out evenly goes to the cells that still cut their note.
            let mut order: Vec<usize> = (0..count).collect();
            order.sort_by_key(|&at| widths[at] >= shown[at].wish(rows));
            for at in order.into_iter().take(spare % count) {
                widths[at] += 1;
            }
            return (shown, widths);
        }
        if count == 1 {
            return (shown, vec![inside]);
        }
        let last = (0..count).max_by_key(|&at| (shown[at].rank, at));
        shown.remove(last.unwrap_or(count - 1));
    }
}

/// The figures as one joined box, `room` cells wide. Empty when there is nothing to show.
pub fn grid(
    figures: &[Figure],
    room: usize,
    rows: Rows,
    top: Top,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let (shown, widths) = fit(figures, room, rows);
    if shown.is_empty() || room < 6 {
        return Vec::new();
    }
    let edge = |left: char, join: char, right: char| -> Vec<char> {
        let mut line = vec![left];
        for (at, w) in widths.iter().enumerate() {
            line.extend(std::iter::repeat_n('─', *w));
            line.push(if at + 1 == widths.len() { right } else { join });
        }
        line
    };
    let mut head = match top {
        Top::Closed => edge('┌', '┬', '┐'),
        Top::Under(_) => edge('├', '┬', '┤'),
    };
    if let Top::Under(Some(at)) = top {
        if let Some(slot) = head.get_mut(at) {
            *slot = match *slot {
                '┬' => '┼',
                '─' => '┴',
                other => other,
            };
        }
    }
    let rule = |line: Vec<char>| Line::styled(line.into_iter().collect::<String>(), theme.border());

    let mut lines = vec![rule(head)];
    let bar = || Span::styled("│", theme.border());
    let mut row = |make: &dyn Fn(&Figure, usize) -> Vec<Span<'static>>| {
        let mut spans = vec![bar()];
        for (figure, w) in shown.iter().zip(&widths) {
            let inner = w.saturating_sub(2);
            let cell = make(figure, inner);
            let used: usize = cell.iter().map(|s| width(&s.content)).sum();
            let ground = if figure.alert {
                Style::new().bg(theme.selected)
            } else {
                Style::new()
            };
            spans.push(Span::styled(" ", ground));
            spans.extend(
                cell.into_iter()
                    .map(|s| Span::styled(s.content, s.style.patch(ground))),
            );
            spans.push(Span::styled(" ".repeat(w.saturating_sub(1 + used)), ground));
            spans.push(bar());
        }
        lines.push(Line::from(spans));
    };

    row(&|figure, room| vec![Span::styled(clip(&figure.label, room), theme.faint())]);
    row(&|figure, room| value_cell(figure, room, theme));
    if rows == Rows::Full {
        row(&|figure, room| vec![Span::styled(clip_list(&figure.note, room), theme.dim())]);
    }
    lines.push(rule(edge('└', '┴', '┘')));
    lines
}

/// The value, cut to its room, with the days beside it when at least five of them fit.
fn value_cell(figure: &Figure, room: usize, theme: &Theme) -> Vec<Span<'static>> {
    let mut cell = Vec::new();
    let mut used = 0;
    for part in &figure.value {
        let left = room.saturating_sub(used);
        if left == 0 {
            break;
        }
        let text = clip(&part.content, left);
        used += width(&text);
        cell.push(Span::styled(text, part.style));
    }
    let columns = figure.days.len().min(room.saturating_sub(used + 2));
    if columns >= 5 {
        cell.push(Span::raw(" ".repeat(room - used - columns)));
        cell.extend(spark(
            &figure.days[figure.days.len() - columns..],
            theme.border_strong(),
            theme.accent(),
        ));
    }
    cell
}

/// One column a day against the largest, the last one in its own colour. A day with nothing
/// is a gap, and one with little still shows.
pub fn spark(days: &[u64], past: Style, last: Style) -> Vec<Span<'static>> {
    let most = days.iter().copied().max().unwrap_or(0);
    let column = |value: u64| -> char {
        if value == 0 || most == 0 {
            return ' ';
        }
        let step = (value as f64 / most as f64 * SPARKS.len() as f64).ceil() as usize;
        SPARKS[step.clamp(1, SPARKS.len()) - 1]
    };
    let Some((today, before)) = days.split_last() else {
        return Vec::new();
    };
    vec![
        Span::styled(before.iter().map(|d| column(*d)).collect::<String>(), past),
        Span::styled(column(*today).to_string(), last),
    ]
}

/// The figures without a box, label over value, for use inside a panel.
pub fn strip(figures: &[Figure], room: usize, theme: &Theme) -> Vec<Line<'static>> {
    let (shown, widths) = fit(figures, room, Rows::Short);
    let mut labels = Vec::new();
    let mut values = Vec::new();
    for (figure, w) in shown.iter().zip(&widths) {
        labels.extend(fill(
            vec![Span::styled(figure.label.clone(), theme.dim())],
            w.saturating_sub(1),
        ));
        labels.push(Span::raw("  "));
        values.extend(fill(figure.value.clone(), w.saturating_sub(1)));
        values.push(Span::raw("  "));
    }
    if labels.is_empty() {
        return Vec::new();
    }
    vec![Line::from(labels), Line::from(values)]
}

/// `[ LABEL ] ─────`: the start of a part inside a panel.
pub fn heading(label: &str, room: usize, theme: &Theme) -> Line<'static> {
    let label = label.to_ascii_uppercase();
    let rule = room.saturating_sub(width(&label) + 5);
    Line::from(vec![
        Span::styled("[ ", theme.dim()),
        Span::styled(label, theme.faint()),
        Span::styled(" ] ", theme.dim()),
        Span::styled("─".repeat(rule), theme.border()),
    ])
}

/// `left` and `right` at the two ends of a row `room` cells wide, on one ground.
pub fn between(
    left: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
    room: usize,
    ground: Style,
) -> Line<'static> {
    let end: usize = right.iter().map(|s| width(&s.content)).sum();
    let mut spans = fill(left, room.saturating_sub(end + usize::from(end > 0)));
    if end > 0 {
        spans.push(Span::raw(" "));
    }
    spans.extend(right);
    Line::from(
        spans
            .into_iter()
            .map(|s| Span::styled(s.content, s.style.patch(ground)))
            .collect::<Vec<_>>(),
    )
}

/// A panel with its name in the frame, in the brand's colour while it has the keys.
pub fn panel(title: &str, focused: bool, theme: &Theme) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Plain)
        .border_style(if focused {
            theme.accent()
        } else {
            theme.border()
        })
        .title_top(theme.eyebrow(title, focused))
}

/// Draws the grid with as much of each figure as the area's height has room for.
pub fn draw(frame: &mut Frame, figures: &[Figure], area: Rect, theme: &Theme) {
    let rows = if area.height >= 5 {
        Rows::Full
    } else {
        Rows::Short
    };
    let lines = grid(figures, area.width as usize, rows, Top::Closed, theme);
    frame.render_widget(Paragraph::new(lines), area);
}

/// Where an experience stands: the one step it counts for when a project is shown as a bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    NeedsInput,
    Learning,
    Live,
    Ready,
    SetUp,
    Paused,
    Stopped,
}

impl Standing {
    const ORDER: [Standing; 7] = [
        Standing::NeedsInput,
        Standing::Learning,
        Standing::Live,
        Standing::Ready,
        Standing::SetUp,
        Standing::Paused,
        Standing::Stopped,
    ];

    pub fn of(experience: &Value) -> Self {
        let stage = experience
            .get("stage")
            .and_then(Value::as_str)
            .unwrap_or("idle");
        let says = |key: &str| experience.get(key).and_then(Value::as_bool) == Some(true);
        let live = says("served")
            || experience
                .pointer("/serving/live")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        match stage {
            "needs_input" => Standing::NeedsInput,
            _ if says("needs_input") => Standing::NeedsInput,
            "setting_up" | "training" | "updating" => Standing::Learning,
            _ if live => Standing::Live,
            "ready" => Standing::Ready,
            "paused" | "archived" => Standing::Paused,
            "error" => Standing::Stopped,
            _ => Standing::SetUp,
        }
    }

    /// Its own sign beside the colour, so the two never depend on each other.
    pub fn glyph(self) -> &'static str {
        match self {
            Standing::NeedsInput => "◇",
            Standing::Learning => "◈",
            Standing::Live => "▪",
            Standing::Ready => "▫",
            Standing::SetUp => "○",
            Standing::Paused => "‖",
            Standing::Stopped => "×",
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Standing::NeedsInput => "needs input",
            Standing::Learning => "learning",
            Standing::Live => "live",
            Standing::Ready => "ready",
            Standing::SetUp => "set up",
            Standing::Paused => "paused",
            Standing::Stopped => "stopped",
        }
    }

    pub fn style(self, theme: &Theme) -> Style {
        match self {
            Standing::NeedsInput => theme.amber(),
            Standing::Learning => theme.accent(),
            Standing::Live => theme.green(),
            Standing::Ready => theme.faint(),
            Standing::SetUp | Standing::Paused => theme.dim(),
            Standing::Stopped => theme.red(),
        }
    }
}

/// `a, b, c` in its room: whole entries and `…` for the rest where it fits, or the first
/// one cut.
fn clip_list(text: &str, room: usize) -> String {
    if width(text) <= room {
        return text.to_string();
    }
    let mut entries = text.split(", ");
    let mut kept = entries.next().unwrap_or_default().to_string();
    if width(&kept) > room {
        return clip(&kept, room);
    }
    for entry in entries {
        let next = format!("{kept}, {entry}");
        if width(&next) + 3 > room {
            break;
        }
        kept = next;
    }
    if width(&kept) + 3 <= room {
        kept.push_str(", …");
    }
    kept
}

/// How many stand at each step, in the order of the steps, without the empty ones.
pub fn counts<'a>(experiences: impl Iterator<Item = &'a Value>) -> Vec<(Standing, usize)> {
    let mut found = [0usize; Standing::ORDER.len()];
    for experience in experiences {
        let standing = Standing::of(experience);
        if let Some(at) = Standing::ORDER.iter().position(|one| *one == standing) {
            found[at] += 1;
        }
    }
    Standing::ORDER
        .into_iter()
        .zip(found)
        .filter(|(_, count)| *count > 0)
        .collect()
}

/// `4 ready, 1 paused`.
pub fn in_words(counts: &[(Standing, usize)]) -> String {
    counts
        .iter()
        .map(|(standing, count)| format!("{count} {}", standing.word()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A bar shared out by step, then the same in words.
pub fn mix(counts: &[(Standing, usize)], room: usize, theme: &Theme) -> Vec<Span<'static>> {
    let total: usize = counts.iter().map(|(_, count)| count).sum();
    if total == 0 {
        return Vec::new();
    }
    let bar = (room / 3).clamp(6, 14).max(counts.len());
    let mut spans = Vec::new();
    let (mut seen, mut drawn) = (0, 0);
    for (at, (standing, count)) in counts.iter().enumerate() {
        seen += count;
        // Every step keeps at least one cell, and the ones after it keep theirs.
        let after = counts.len() - at - 1;
        let end = (seen * bar).div_ceil(total).max(drawn + 1).min(bar - after);
        spans.push(Span::styled("━".repeat(end - drawn), standing.style(theme)));
        drawn = end;
    }
    spans.push(Span::raw("  "));
    spans.push(Span::styled(
        clip_list(&in_words(counts), room.saturating_sub(bar + 2)),
        theme.dim(),
    ));
    spans
}

/// The sign before a state's word, the same on every screen and in every command.
pub fn state_sign(word: &str) -> Option<char> {
    Some(match word {
        "Training" | "Setting up" | "Updating" => '◈',
        "Needs input" => '◇',
        "Live" | "Yes" => '▪',
        "Ready" => '▫',
        "Paused" | "Archived" => '‖',
        "Error" => '×',
        "Idle" | "Off" | "No" => '○',
        _ => return None,
    })
}

/// `Select ↑/↓ │ Quit Ctrl+Q`: what the keys do. Where they do not all fit, the ones named
/// in `first_to_go` leave in that order, so that the way out is always on screen.
pub fn keys(
    pairs: &[(&str, &str)],
    first_to_go: &[&str],
    room: usize,
    theme: &Theme,
) -> Line<'static> {
    let mut shown = pairs.to_vec();
    let cost = |shown: &[(&str, &str)]| {
        let words: usize = shown
            .iter()
            .map(|(name, key)| width(name) + 1 + width(key))
            .sum();
        words + shown.len().saturating_sub(1) * 3
    };
    for gone in first_to_go {
        if cost(&shown) <= room {
            break;
        }
        shown.retain(|(name, _)| name != gone);
    }
    let mut spans = Vec::new();
    for (at, (name, key)) in shown.into_iter().enumerate() {
        if at > 0 {
            spans.push(Span::styled(" │ ", theme.dim()));
        }
        spans.push(Span::styled(name.to_string(), theme.ink()));
        spans.push(Span::styled(format!(" {key}"), theme.dim()));
    }
    Line::from(spans)
}

/// The signs that stand for a state, with the colour that goes with each.
fn sign_style(sign: char, theme: &Theme) -> Option<Style> {
    Some(match sign {
        '▪' | '◆' => theme.green(),
        '◈' => theme.accent(),
        '◇' => theme.amber(),
        '×' => theme.red(),
        '○' | '▫' | '‖' => theme.dim(),
        _ => return None,
    })
}

/// A printed line of a command in the board's colours: quiet frames and labels, signs and
/// bars in the colour of what they mean. The text itself is never changed, and a line that
/// is not part of a table or a row of signs keeps the plain ink.
pub fn dress(text: &str, theme: &Theme) -> Line<'static> {
    let marks: Vec<char> = text.chars().collect();
    let Some(first) = marks.first().copied() else {
        return Line::raw("");
    };
    let framed = matches!(first, '┌' | '├' | '└');
    let row = first == '│' && marks.last() == Some(&'│');
    let signs = text.starts_with("[ ") || sign_style(first, theme).is_some();
    if !(framed || row || signs) {
        return Line::styled(text.to_string(), theme.ink());
    }

    let mut styles: Vec<Style> = vec![theme.ink(); marks.len()];
    if framed || text.starts_with("[ ") {
        // A chip is in the colour of the sign it opens with; a title is in ink.
        let mut inside = None;
        for (at, mark) in marks.iter().enumerate() {
            styles[at] = match mark {
                '[' => {
                    let tone = marks.get(at + 2).and_then(|sign| sign_style(*sign, theme));
                    inside = Some(tone.unwrap_or(theme.ink()));
                    theme.dim()
                }
                ']' => {
                    inside = None;
                    theme.dim()
                }
                _ if inside.is_some() => inside.unwrap_or_default().add_modifier(Modifier::BOLD),
                _ if framed => theme.border(),
                _ => theme.ink(),
            };
        }
    }
    for at in 0..marks.len() {
        let mark = marks[at];
        let before = at.checked_sub(1).map(|at| marks[at]);
        let after = marks.get(at + 1).copied();
        if row {
            match mark {
                '│' => styles[at] = theme.border(),
                '━' => styles[at] = theme.accent(),
                '─' => styles[at] = theme.track(),
                '▁'..='█' => styles[at] = theme.border_strong(),
                _ => {}
            }
        }
        // In a table a sign opens its cell; elsewhere it stands alone between spaces.
        let opens = if row {
            at >= 2 && before == Some(' ') && matches!(marks[at - 2], ' ' | '│')
        } else {
            !framed && matches!(before, None | Some(' '))
        };
        if opens && matches!(after, None | Some(' ')) {
            if let Some(style) = sign_style(mark, theme) {
                styles[at] = style;
            }
        }
    }
    if row {
        quiet_labels(&marks, &mut styles, theme);
    }

    let mut spans: Vec<Span<'static>> = Vec::new();
    for (mark, style) in marks.into_iter().zip(styles) {
        match spans.last_mut() {
            Some(span) if span.style == style => span.content.to_mut().push(mark),
            _ => spans.push(Span::styled(mark.to_string(), style)),
        }
    }
    Line::from(spans)
}

/// Capital labels at the start of a row, and a heading row made of nothing else, in grey.
/// Only a heading may hold a figure, as in `LAST 7 DAYS`.
fn quiet_labels(marks: &[char], styles: &mut [Style], theme: &Theme) {
    let mut cells = Vec::new();
    let mut at = 1;
    while at < marks.len() {
        if matches!(marks[at], ' ' | '│') {
            at += 1;
            continue;
        }
        let from = at;
        while at < marks.len()
            && marks[at] != '│'
            && !(marks[at] == ' ' && matches!(marks.get(at + 1), Some(' ' | '│')))
        {
            at += 1;
        }
        cells.push(from..at);
    }
    let capitals = |cell: &Range<usize>| {
        marks[cell.start].is_alphabetic() && !marks[cell.clone()].iter().any(|c| c.is_lowercase())
    };
    let heading = cells.iter().all(capitals);
    for cell in cells {
        let figure = marks[cell.clone()].iter().any(|c| c.is_numeric());
        if !capitals(&cell) || (figure && !heading) {
            return;
        }
        styles[cell].fill(theme.faint());
    }
}

/// The line with terminal colour codes, for commands that print and end.
pub fn ansi(line: &Line<'_>) -> String {
    let mut text = String::new();
    for span in &line.spans {
        let style = line.style.patch(span.style);
        let mut codes = Vec::new();
        if style.add_modifier.contains(Modifier::BOLD) {
            codes.push("1".to_string());
        }
        match style.fg {
            Some(Color::Indexed(n)) => codes.push(format!("38;5;{n}")),
            Some(Color::Rgb(r, g, b)) => codes.push(format!("38;2;{r};{g};{b}")),
            _ => {}
        }
        if codes.is_empty() || span.content.trim().is_empty() {
            text.push_str(&span.content);
        } else {
            text.push_str(&format!("\x1b[{}m{}\x1b[0m", codes.join(";"), span.content));
        }
    }
    text
}

/// The rows `from..to` of a list that keep `chosen` in sight.
pub fn window(chosen: usize, count: usize, room: usize) -> (usize, usize) {
    let room = room.max(1);
    let from = chosen
        .saturating_sub(room / 2)
        .min(count.saturating_sub(room));
    (from, (from + room).min(count))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text(lines: &[Line<'static>]) -> Vec<String> {
        lines
            .iter()
            .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    fn six() -> Vec<Figure> {
        let theme = Theme::indexed();
        vec![
            Figure::new("Projects", "3", theme.ink()).rank(3),
            Figure::new("Experiences", "7", theme.ink()).rank(2),
            Figure::new("Live", "2", theme.green()).note("Order dispatch"),
            Figure::new("Learning", "1", theme.accent()),
            Figure::new("Needs input", "0", theme.dim()),
            Figure::new("Tokens today", "84.2k", theme.ink())
                .days(vec![3, 0, 9, 12, 6, 24])
                .rank(1),
        ]
    }

    #[test]
    fn the_grid_is_one_box_whose_lines_meet() {
        for room in [40, 60, 78, 112, 200] {
            let lines = text(&grid(&six(), room, Rows::Full, Top::Closed, &Theme::mono()));
            assert_eq!(lines.len(), 5, "{lines:?}");
            for line in &lines {
                assert_eq!(width(line), room, "{room}: {line}");
            }
            // Where a cell ends, the edges above and below have their joint.
            let columns = |line: &str, marks: &str| -> Vec<usize> {
                line.chars()
                    .enumerate()
                    .filter(|(_, c)| marks.contains(*c))
                    .map(|(at, _)| at)
                    .collect()
            };
            assert_eq!(columns(&lines[0], "┌┬┐"), columns(&lines[1], "│"));
            assert_eq!(columns(&lines[4], "└┴┘"), columns(&lines[3], "│"));
        }
    }

    #[test]
    fn a_narrow_grid_drops_the_least_needed_figures_and_cuts_no_label() {
        let wide = text(&grid(&six(), 112, Rows::Short, Top::Closed, &Theme::mono()));
        assert!(wide[1].contains("PROJECTS") && wide[1].contains("TOKENS TODAY"));
        let narrow = text(&grid(&six(), 50, Rows::Short, Top::Closed, &Theme::mono()));
        assert!(!narrow[1].contains("PROJECTS"), "{narrow:?}");
        for kept in ["LIVE", "LEARNING", "NEEDS INPUT"] {
            assert!(narrow[1].contains(kept), "{kept}: {narrow:?}");
        }
        assert!(!narrow[1].contains('…'), "{narrow:?}");
        assert!(grid(&[], 80, Rows::Full, Top::Closed, &Theme::mono()).is_empty());
    }

    #[test]
    fn a_grid_under_a_card_joins_the_line_that_comes_down() {
        let lines = text(&grid(
            &six()[..2],
            41,
            Rows::Short,
            Top::Under(Some(10)),
            &Theme::mono(),
        ));
        assert!(lines[0].starts_with('├') && lines[0].ends_with('┤'));
        assert_eq!(lines[0].chars().nth(10), Some('┴'));
        let joint = lines[0].chars().position(|c| c == '┬').unwrap();
        let both = text(&grid(
            &six()[..2],
            41,
            Rows::Short,
            Top::Under(Some(joint)),
            &Theme::mono(),
        ));
        assert_eq!(both[0].chars().nth(joint), Some('┼'));
    }

    #[test]
    fn a_day_with_nothing_is_a_gap_and_a_small_one_still_shows() {
        let drawn: String = spark(&[0, 1, 500, 1000], Style::new(), Style::new())
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert_eq!(drawn, " ▁▄█");
        assert!(spark(&[], Style::new(), Style::new()).is_empty());
    }

    #[test]
    fn an_experience_counts_once_at_the_step_that_matters_most() {
        let all = [
            json!({"stage": "training", "served": true}),
            json!({"stage": "ready", "served": true}),
            json!({"stage": "ready"}),
            json!({"stage": "paused", "needs_input": true}),
            json!({"stage": "idle"}),
        ];
        let found = counts(all.iter());
        assert_eq!(
            in_words(&found),
            "1 needs input, 1 learning, 1 live, 1 ready, 1 set up"
        );
        assert_eq!(found.iter().map(|(_, n)| n).sum::<usize>(), all.len());
    }

    #[test]
    fn every_step_has_a_part_of_the_bar() {
        let found = [
            (Standing::Learning, 1),
            (Standing::Live, 40),
            (Standing::Stopped, 1),
        ];
        let spans = mix(&found, 60, &Theme::truecolor());
        let parts: Vec<usize> = spans[..3].iter().map(|s| width(&s.content)).collect();
        assert!(parts.iter().all(|w| *w >= 1), "{parts:?}");
        assert_eq!(parts.iter().sum::<usize>(), 14);
        assert!(mix(&[], 60, &Theme::mono()).is_empty());
    }

    #[test]
    fn a_list_is_cut_at_whole_entries() {
        assert_eq!(clip_list("3 ready, 1 paused", 17), "3 ready, 1 paused");
        assert_eq!(clip_list("3 ready, 1 paused", 16), "3 ready, …");
        assert_eq!(clip_list("24.6k serving, 142 reqs", 14), "24.6k serving");
        assert_eq!(clip_list("Order dispatch, Returns", 9), "Order di…");
        for room in 0..30 {
            assert!(width(&clip_list("1 learning, 1 live, 1 ready", room)) <= room);
        }
    }

    #[test]
    fn dressing_a_line_colours_signs_and_frames_and_changes_no_text() {
        let theme = Theme::indexed();
        let style_of = |line: &Line<'static>, part: &str| {
            line.spans
                .iter()
                .find(|s| s.content.contains(part))
                .map(|s| s.style)
                .unwrap_or_else(|| panic!("{part:?} in {line:?}"))
        };
        for text in [
            "┌─ [ 3 project(s) ] ───┐",
            "├──────────────────────┤",
            "│ SLUG   STAGE         │",
            "│ math   ◈ Training    │",
            "│ STAGE  ▪ Live  3 × 4 │",
            "[ ORDER DISPATCH ]  [ ▪ LIVE ]",
            "▪ PLAN ─ ◈ TRAIN ─ ○ SERVE",
            "Answer 3 × 4 with care.",
            "",
        ] {
            let line = dress(text, &theme);
            let same: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            assert_eq!(same, text);
        }
        let row = dress("│ STAGE  ▪ Live  3 × 4 │", &theme);
        assert_eq!(style_of(&row, "STAGE"), theme.faint());
        assert_eq!(style_of(&row, "▪"), theme.green());
        assert_eq!(style_of(&row, "×"), theme.ink());
        let chips = dress("[ ORDER DISPATCH ]  [ ▪ LIVE ]", &theme);
        assert_eq!(
            style_of(&chips, "LIVE"),
            theme.green().add_modifier(Modifier::BOLD)
        );
        let heading = dress("│ TODAY    │ LAST 7 DAYS │ ALL TIME  │", &theme);
        for label in ["TODAY", "LAST 7 DAYS", "ALL TIME"] {
            assert_eq!(style_of(&heading, label), theme.faint(), "{label}");
        }
        let named = dress("│ LEAN 4 PLANNER   Ready │", &theme);
        assert_eq!(style_of(&named, "LEAN 4 PLANNER"), theme.ink());
        let prose = dress("Answer 3 × 4 with care.", &theme);
        assert_eq!(prose.spans.len(), 1);
    }

    #[test]
    fn colour_codes_wrap_the_parts_and_plain_ink_has_none() {
        let line = dress("│ ▪ Live │", &Theme::indexed());
        let printed = ansi(&line);
        assert!(printed.contains("\x1b[38;5;41m▪\x1b[0m"), "{printed:?}");
        let plain = ansi(&dress("│ ▪ Live │", &Theme::mono()));
        assert_eq!(plain, "│ ▪ Live │");
    }

    #[test]
    fn the_way_out_stays_among_the_keys() {
        let pairs = [("Pane", "Tab"), ("Usage", "g"), ("Quit", "Ctrl+Q")];
        let said = |room| keys(&pairs, &["Usage", "Pane"], room, &Theme::mono()).to_string();
        assert_eq!(said(80), "Pane Tab │ Usage g │ Quit Ctrl+Q");
        assert_eq!(said(25), "Pane Tab │ Quit Ctrl+Q");
        assert_eq!(said(12), "Quit Ctrl+Q");
    }

    #[test]
    fn the_chosen_row_stays_in_sight() {
        for (count, room) in [(3, 8), (8, 8), (40, 7), (5, 1)] {
            for chosen in 0..count {
                let (from, to) = window(chosen, count, room);
                assert!(
                    (from..to).contains(&chosen),
                    "{chosen} of {count} in {room}"
                );
                assert_eq!(to - from, count.min(room));
            }
        }
    }
}
