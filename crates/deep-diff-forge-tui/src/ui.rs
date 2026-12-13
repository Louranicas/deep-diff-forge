//! Frame composition: assemble the chrome, the ranked file tree, and the diff
//! pane into one screen, plus a headless renderer for `review --probe`/tests.
//!
//! Layout is three vertical bands — a menu bar, the main area, a status bar —
//! and the main area splits into the file tree and the diff pane. The focused
//! pane gets an accent border; a `?` help card draws as a centred overlay. All
//! attacker-controlled text (paths, diff bodies, note bodies) is neutralised by
//! the child modules before it reaches a cell.

use crate::chrome::{help_lines, menu_bar, status_bar};
use crate::command::Command;
use crate::diffview::{Footer, diff_window};
use crate::paint::safe_span;
use crate::state::{Focus, Overlay, ReviewApp};
use crate::theme::Palette;
use crate::tree::{selected_row, tree_window};
use ratatui::Frame;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::CellWidth;
use ratatui::layout::{Constraint, Direction, Layout, Margin, Position, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
    Wrap,
};

/// The cockpit's four rectangles in a terminal `area`: the menu bar, the file tree, the
/// diff pane and the status bar. Rendering and mouse hit-testing both use it, so a click
/// resolves against the panes the reviewer sees.
struct Panes {
    menu: Rect,
    tree: Rect,
    diff: Rect,
    status: Rect,
}

impl Panes {
    fn of(area: Rect) -> Self {
        let bands = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Min(0),
                Constraint::Length(1),
            ])
            .split(area);
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(32), Constraint::Percentage(68)])
            .split(bands[1]);
        Self {
            menu: bands[0],
            tree: cols[0],
            diff: cols[1],
            status: bands[2],
        }
    }
}

/// Where a frame drew its panes and which tree row it showed first, so a mouse click maps to
/// what the reviewer clicked on. Build it from the same app state and area as the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HitMap {
    menu: Rect,
    tree_rows: Rect,
    tree_scroll: usize,
    diff: Rect,
}

/// What a click at one screen cell lands on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hit {
    /// A menu-bar column.
    Menu(u16),
    /// A row of the whole file tree (not a screen row).
    TreeRow(usize),
    /// Inside the diff pane's border.
    Diff,
    /// Borders, the status bar, or outside the frame.
    Nothing,
}

impl HitMap {
    /// The hit map of a frame rendered from `app` into `area`.
    #[must_use]
    pub fn of(app: &ReviewApp, area: Rect) -> Self {
        let panes = Panes::of(area);
        let tree_rows = panes.tree.inner(Margin::new(1, 1));
        Self {
            menu: panes.menu,
            tree_rows,
            tree_scroll: tree_scroll(app, usize::from(tree_rows.height)),
            diff: panes.diff.inner(Margin::new(1, 1)),
        }
    }

    pub(crate) fn hit(&self, column: u16, row: u16) -> Hit {
        let at = Position::new(column, row);
        if self.menu.contains(at) {
            Hit::Menu(column - self.menu.x)
        } else if self.tree_rows.contains(at) {
            Hit::TreeRow(self.tree_scroll + usize::from(row - self.tree_rows.y))
        } else if self.diff.contains(at) {
            Hit::Diff
        } else {
            Hit::Nothing
        }
    }
}

/// Render the whole review cockpit into a frame.
pub fn render(frame: &mut Frame, app: &ReviewApp) {
    let palette = app.theme().palette();
    let area = frame.area();
    let panes = Panes::of(area);

    let chrome_bg = Style::default().bg(palette.menu_bg);
    frame.render_widget(
        Paragraph::new(menu_bar(app, &palette, usize::from(panes.menu.width))).style(chrome_bg),
        panes.menu,
    );

    render_tree(frame, app, &palette, panes.tree);
    render_diff(frame, app, &palette, panes.diff);

    frame.render_widget(
        Paragraph::new(status_bar(app, &palette, usize::from(panes.status.width))).style(chrome_bg),
        panes.status,
    );

    match app.overlay() {
        Overlay::Help => render_help(frame, &palette, area),
        Overlay::Palette => render_palette(frame, app, &palette, area),
        Overlay::Panel => render_panel(frame, app, &palette, area),
        Overlay::None => {}
    }
}

fn render_tree(frame: &mut Frame, app: &ReviewApp, palette: &Palette, area: Rect) {
    let border = if app.focus() == Focus::Sidebar {
        palette.accent
    } else {
        palette.border
    };
    let title = format!(" Files (ranked) · {} ", app.file_count());
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border))
        .title(Line::from(Span::styled(
            title,
            Style::default().fg(palette.accent),
        )));
    let inner_height = usize::from(area.height.saturating_sub(2));
    let scroll = tree_scroll(app, inner_height);
    frame.render_widget(
        Paragraph::new(tree_window(
            app,
            palette,
            scroll..scroll.saturating_add(inner_height),
        ))
        .block(block),
        area,
    );
}

/// The first tree row a viewport of `height` rows shows: the selection stays visible.
fn tree_scroll(app: &ReviewApp, height: usize) -> usize {
    keep_visible(selected_row(app), height)
}

fn render_diff(frame: &mut Frame, app: &ReviewApp, palette: &Palette, area: Rect) {
    let border = if app.focus() == Focus::Diff {
        palette.accent
    } else {
        palette.border
    };
    let pos = if app.is_empty() {
        0
    } else {
        app.selected_index() + 1
    };
    let title = format!(
        " review · {}/{} files · {} ",
        pos,
        app.file_count(),
        app.layout().label()
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border))
        .title(Line::from(Span::styled(
            title,
            Style::default().fg(palette.accent),
        )));
    let inner_width = usize::from(area.width.saturating_sub(2));
    let inner_height = usize::from(area.height.saturating_sub(2));
    // One continuous document of all files; the selected file's section start is
    // the scroll anchor, and `app.scroll()` is the manual delta from there. Only the
    // visible rows are built, and they are drawn unscrolled: ratatui's paragraph offset
    // is a `u16`, which pinned every view past document row 65,535 there.
    let window = diff_window(app, palette, inner_width, app.scroll(), inner_height);
    let total = window.total;
    frame.render_widget(Paragraph::new(window.lines).block(block), area);
    // The frame's budget footer (lane TUI-W row 5 and fix round row 5; Vesper's answers 3 and 4):
    // in rows of its own at the foot of the pane, below the document, whole, in the cockpit's
    // reversed accent style, which source text never takes (row 6's code-point tokens take it
    // too, inside a source row); the document scrolls above it and cannot reach it. Below 22 by 3
    // inner cells the pane shows the resize state alone, in its first row.
    let style = Style::default()
        .fg(palette.accent)
        .add_modifier(ratatui::style::Modifier::REVERSED);
    let inner = Rect {
        x: area.x + 1,
        y: area.y + 1,
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(2),
    };
    let painted = |rows: Vec<String>| -> Vec<Line<'static>> {
        rows.into_iter()
            .map(|piece| {
                let pad =
                    usize::from(inner.width).saturating_sub(crate::cells::drawn_width(&piece));
                Line::from(Span::styled(format!("{piece}{}", " ".repeat(pad)), style))
            })
            .collect()
    };
    match window.footer {
        Some(Footer::Rows(rows)) => {
            let count = u16::try_from(rows.len())
                .unwrap_or(u16::MAX)
                .min(inner.height);
            let foot = Rect {
                y: inner.y + inner.height - count,
                height: count,
                ..inner
            };
            frame.render_widget(Clear, foot);
            frame.render_widget(Paragraph::new(painted(rows)), foot);
        }
        Some(Footer::Resize(text)) => {
            frame.render_widget(Clear, inner);
            if let Some(text) = text.filter(|_| inner.height > 0) {
                let first = Rect { height: 1, ..inner };
                frame.render_widget(Paragraph::new(painted(vec![text.to_string()])), first);
            }
        }
        None => {}
    }
    // A scrollbar on the right border when the document overflows the viewport.
    if total > inner_height {
        let track = Rect {
            x: area.x,
            y: area.y + 1,
            width: area.width,
            height: area.height.saturating_sub(2),
        };
        let mut sb = ScrollbarState::new(total).position(window.offset);
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .thumb_style(Style::default().fg(palette.accent))
                .track_style(Style::default().fg(palette.border))
                .begin_symbol(None)
                .end_symbol(None),
            track,
            &mut sb,
        );
    }
}

fn render_help(frame: &mut Frame, palette: &Palette, area: Rect) {
    let popup = centered(area, 86, 28);
    frame.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(palette.accent))
        .style(Style::default().bg(palette.menu_bg))
        .title(Line::from(Span::styled(
            " Help ",
            Style::default().fg(palette.accent),
        )));
    frame.render_widget(
        Paragraph::new(help_lines(palette))
            .block(block)
            .wrap(Wrap { trim: false }),
        popup,
    );
}

/// The command palette: pick an engine capability to run.
fn render_palette(frame: &mut Frame, app: &ReviewApp, palette: &Palette, area: Rect) {
    let commands = Command::all();
    let popup = centered(area, 88, 14);
    frame.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(palette.accent))
        .style(Style::default().bg(palette.menu_bg))
        .title(Line::from(Span::styled(
            " Command palette ",
            Style::default().fg(palette.accent),
        )))
        .title_bottom(Line::from(Span::styled(
            " ↑/↓ move · Enter run · Esc close ",
            Style::default().fg(palette.dim),
        )));
    let mut lines = Vec::with_capacity(commands.len());
    for (i, command) in commands.iter().enumerate() {
        let selected = i == app.palette_index();
        let (marker, label_style) = if selected {
            (
                "▶ ",
                Style::default()
                    .fg(palette.accent)
                    .add_modifier(ratatui::style::Modifier::BOLD),
            )
        } else {
            ("  ", Style::default().fg(palette.fg))
        };
        lines.push(Line::from(vec![
            Span::styled(marker, Style::default().fg(palette.accent)),
            Span::styled(
                format!("{:<6}", command.menu()),
                Style::default().fg(palette.dim),
            ),
            Span::styled(format!("{:<13}", command.label()), label_style),
            Span::styled(
                format!(" [{}] {}", command.shortcut(), command.hint()),
                Style::default().fg(palette.dim),
            ),
        ]));
    }
    frame.render_widget(Paragraph::new(lines).block(block), popup);
}

/// The result panel of the last-run command (scrollable, terminal-safe).
fn render_panel(frame: &mut Frame, app: &ReviewApp, palette: &Palette, area: Rect) {
    let popup = centered(
        area,
        area.width.saturating_sub(8),
        area.height.saturating_sub(4),
    );
    frame.render_widget(Clear, popup);
    let out = app.panel();
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(palette.accent))
        .style(Style::default().bg(palette.menu_bg))
        .title(Line::from(safe_span(
            &format!(" {} ", out.title),
            Style::default().fg(palette.accent),
        )))
        .title_bottom(Line::from(Span::styled(
            " ↑/↓ scroll · Esc back · q quit ",
            Style::default().fg(palette.dim),
        )));
    let inner_width = usize::from(popup.width.saturating_sub(2));
    let inner_height = usize::from(popup.height.saturating_sub(2));
    let (visible, total, offset) = panel_window(
        out,
        app.panel_marks(),
        palette,
        inner_width,
        app.panel_scroll(),
        inner_height,
    );
    frame.render_widget(Paragraph::new(visible).block(block), popup);
    if total > inner_height {
        let track = Rect {
            x: popup.x,
            y: popup.y + 1,
            width: popup.width,
            height: popup.height.saturating_sub(2),
        };
        let mut sb = ScrollbarState::new(total).position(offset);
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .thumb_style(Style::default().fg(palette.accent))
                .track_style(Style::default().fg(palette.border))
                .begin_symbol(None)
                .end_symbol(None),
            track,
            &mut sb,
        );
    }
}

/// The rows of the panel in view (`height` of them from row `scroll`, clamped to the last row),
/// how many rows the whole panel has, and the clamped offset.
///
/// Each output line wraps at the panel's inner width: a note longer than the panel used to be cut
/// off, losing the end of a security warning (bug hunt 2026-10-28, H4-08). Escaping comes first,
/// so a wrapped row never outgrows the panel. Every row a line wraps into keeps the line's own
/// indent, so a note's body (indented) never has a row where headings begin: an agent's body
/// padded to the panel's width put a row `system · grounded · src/lib.rs` in a heading's place
/// (lane TUI round 2, row 1). A heading row (`marks`) takes the colour of its grounding level,
/// from `grounding_of`, the word's one source. Only the rows in view are built: every line was
/// escaped and wrapped on every frame, so a key in the panel of a large `review json` cost the
/// whole output (lane TUI, TUI-05).
pub(crate) fn panel_window(
    out: &crate::command::CommandOutput,
    marks: &[Option<deep_diff_forge_agent::GroundingLevel>],
    palette: &Palette,
    width: usize,
    scroll: usize,
    height: usize,
) -> (Vec<Line<'static>>, usize, usize) {
    // A heading's continuation rows hang two cells in, so only a heading's first row stands at
    // the heading column (lane TUI closing, row 2: a patch path padded to the panel's width put
    // `system · grounded · src/lib.rs` at the heading column on a heading's second row).
    let hang = |i: usize| {
        if marks.get(i).copied().flatten().is_some() {
            2
        } else {
            0
        }
    };
    let total: usize = out
        .lines
        .iter()
        .enumerate()
        .map(|(i, l)| panel_rows(l, width, hang(i)))
        .sum();
    let offset = scroll.min(total.saturating_sub(1));
    let window = offset..offset.saturating_add(height);
    let mut visible: Vec<Line<'static>> = Vec::with_capacity(height.min(total));
    let mut row = 0;
    for (i, l) in out.lines.iter().enumerate() {
        if row >= window.end {
            break;
        }
        let n = panel_rows(l, width, hang(i));
        if row + n > window.start {
            let style = match marks.get(i).copied().flatten() {
                Some(level) => Style::default().fg(crate::theme::grounding_colour(level, palette)),
                None => Style::default().fg(palette.fg),
            };
            for (k, piece) in panel_pieces(l, width, hang(i)).into_iter().enumerate() {
                if window.contains(&(row + k)) {
                    visible.push(Line::from(safe_span(&piece, style)));
                }
            }
        }
        row += n;
    }
    (visible, total, offset)
}

/// The leading spaces a panel line's wrapped rows keep: its own, unless they leave no cell.
fn panel_indent(safe: &str, width: usize) -> usize {
    let indent = safe.bytes().take_while(|&b| b == b' ').count();
    if indent < width { indent } else { 0 }
}

/// A panel line's rows at `width`: escaped, then wrapped at the width less its indent, each row
/// carrying the indent; the rows after the first hang `hang` cells further in (none when the
/// width leaves no cell for it).
fn panel_pieces(line: &str, width: usize, hang: usize) -> Vec<String> {
    use crate::cells::{drawn_clip as clip_cells, drawn_wrap as wrap_cells};
    use deep_diff_forge_projection::expand_tabs;
    let safe = deep_diff_forge_core::display_safe(line);
    let indent = panel_indent(&safe, width);
    let pad = " ".repeat(indent);
    let first_width = width - indent;
    let rest = expand_tabs(&safe[indent..]);
    let first = clip_cells(&rest, first_width);
    if hang >= first_width || first.is_empty() || first.len() == rest.len() {
        return wrap_cells(&rest, first_width)
            .into_iter()
            .map(|piece| format!("{pad}{piece}"))
            .collect();
    }
    let more = " ".repeat(indent + hang);
    let mut pieces = vec![format!("{pad}{first}")];
    pieces.extend(
        wrap_cells(&rest[first.len()..], first_width - hang)
            .into_iter()
            .map(|piece| format!("{more}{piece}")),
    );
    pieces
}

/// How many rows a panel line wraps to at `width`: what [`panel_pieces`] gives, counted without
/// escaping or segmenting a line of printable ASCII (one cell per byte).
fn panel_rows(line: &str, width: usize, hang: usize) -> usize {
    if line.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        let indent = panel_indent(line, width);
        let (text, first_width) = (line.len() - indent, width - indent);
        if text <= first_width {
            return 1;
        }
        if hang >= first_width {
            return text.div_ceil(first_width);
        }
        return 1 + (text - first_width).div_ceil(first_width - hang);
    }
    panel_pieces(line, width, hang).len()
}

/// Scroll offset that keeps `row` within a viewport of `height` lines.
fn keep_visible(row: usize, height: usize) -> usize {
    if height == 0 || row < height {
        return 0;
    }
    row - height + 1
}

/// A `w`×`h` rectangle centred in `area`, clamped to `area`.
fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect {
        x: area.x + (area.width.saturating_sub(w)) / 2,
        y: area.y + (area.height.saturating_sub(h)) / 2,
        width: w,
        height: h,
    }
}

/// Render the app to plain text lines via a headless [`TestBackend`].
///
/// Used by tests and by the CLI `review --probe` mode so the render path is
/// exercisable without a live terminal. Fail-soft: returns empty on backend
/// error rather than panicking.
#[must_use]
pub fn render_to_lines(app: &ReviewApp, width: u16, height: u16) -> Vec<String> {
    let mut terminal = match Terminal::new(TestBackend::new(width, height)) {
        Ok(terminal) => terminal,
        Err(infallible) => match infallible {},
    };
    if terminal.draw(|frame| render(frame, app)).is_err() {
        return Vec::new();
    }
    let buffer = terminal.backend().buffer();
    let mut lines = Vec::with_capacity(height as usize);
    for y in 0..height {
        let mut line = String::new();
        let mut x = 0;
        while x < width {
            let cell = &buffer[(x, y)];
            line.push_str(cell.symbol());
            // A wide character fills its cell and the cells it covers; a terminal shows the
            // character once, so the covered cells are skipped (bug hunt 2026-10-28, H4-09), by
            // the renderer's own count of them (lane TUI-W, KI-300: the projection's count left
            // a covered blank in the probe's line after a halfwidth kana with its sound mark).
            x = x.saturating_add(cell.cell_width().max(1));
        }
        lines.push(line.trim_end().to_string());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AppEvent;
    use deep_diff_forge_patch::parse;
    use std::fmt::Write as _;

    const MULTI: &str = "\
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,2 +1,2 @@
 fn keep() {}
-let old = 1;
+let new = 2;
--- a/src/other.rs
+++ b/src/other.rs
@@ -1,1 +1,1 @@
-a
+b
";

    /// The diff pane alone, drawn into a `cols` by `rows` area (inner: two fewer each way):
    /// each row's text and whether every cell of it is in the reversed accent style.
    fn diff_pane(app: &ReviewApp, cols: u16, rows: u16) -> Vec<(String, bool)> {
        let palette = app.theme().palette();
        let mut terminal = Terminal::new(TestBackend::new(cols, rows)).unwrap();
        terminal
            .draw(|frame| render_diff(frame, app, &palette, Rect::new(0, 0, cols, rows)))
            .unwrap();
        let buf = terminal.backend().buffer();
        (1..rows.saturating_sub(1))
            .map(|y| {
                let cells: Vec<&ratatui::buffer::Cell> =
                    (1..cols.saturating_sub(1)).map(|x| &buf[(x, y)]).collect();
                let text: String = cells.iter().map(|c| c.symbol()).collect();
                let reversed = !cells.is_empty()
                    && cells.iter().all(|c| {
                        c.modifier.contains(ratatui::style::Modifier::REVERSED)
                            && c.fg == palette.accent
                    });
                (text.trim_end().to_string(), reversed)
            })
            .collect()
    }

    /// Lane TUI-W fix round, row 5 (Vesper's answer 4, §3), painted: at exactly 22 by 3 inner cells
    /// one document row and the compact footer's two rows, whole and reversed, inline and side by
    /// side, the same at every scroll position; one column or one row less shows the resize state
    /// alone (the shorter `RESIZE` is held by the footer's form member: below 18 columns no pair
    /// of this document has a text cell, so none needs an added reading); a roomy pane shows the
    /// long warning below document rows. Source text that spells
    /// every footer string is drawn as source: not reversed, never in the footer's rows, and with
    /// no budget spent no footer at all.
    #[test]
    fn the_footer_is_whole_reversed_and_below_the_document() {
        let spelled = [
            "Width budget reached",
            "Base-only pairs: 9999+",
            "Resize pane (22x3)",
            "RESIZE",
            "\\ cockpit did not run every added width-model comparison in this frame",
        ];
        let mut patch = String::from("--- a/x.txt\n+++ b/x.txt\n@@ -1,40 +1,40 @@\n");
        for i in 0..35 {
            let _ = writeln!(patch, "-\u{e9}{i}");
        }
        for s in spelled {
            let _ = writeln!(patch, "-{s}");
        }
        for i in 0..35 {
            let _ = writeln!(patch, "+\u{e8}{i}");
        }
        for s in spelled {
            let _ = writeln!(patch, "+{s}");
        }
        let mut app = ReviewApp::from_review(&parse(&patch).unwrap());
        app.handle(AppEvent::ToggleFold);
        crate::diffview::set_test_budgets(Some((usize::MAX, 0)));
        for side in [false, true] {
            if (app.layout() == crate::state::LayoutMode::SideBySide) != side {
                app.handle(AppEvent::ToggleLayout);
            }
            let mut first = None;
            for _ in 0..6 {
                let pane = diff_pane(&app, 24, 5);
                assert_eq!(pane.len(), 3);
                assert!(
                    !pane[0].1,
                    "side {side}: the document row is reversed: {pane:?}"
                );
                assert_eq!(
                    pane[1],
                    ("Width budget reached".to_string(), true),
                    "side {side}"
                );
                assert!(
                    pane[2].0.starts_with("Base-only pairs: "),
                    "side {side}: {pane:?}"
                );
                assert!(pane[2].1, "side {side}");
                let foot = (pane[1].clone(), pane[2].clone());
                assert_eq!(
                    *first.get_or_insert(foot.clone()),
                    foot,
                    "side {side}: scrolled"
                );
                app.handle(AppEvent::ScrollDown);
            }
            for (cols, rows) in [(23, 5), (24, 4)] {
                let pane = diff_pane(&app, cols, rows);
                assert_eq!(
                    pane[0],
                    ("Resize pane (22x3)".to_string(), true),
                    "{cols}x{rows}"
                );
                assert!(
                    pane[1..].iter().all(|(t, _)| t.is_empty()),
                    "{cols}x{rows}: {pane:?}"
                );
            }
            let roomy = diff_pane(&app, 120, 60);
            let reversed: Vec<&(String, bool)> = roomy.iter().filter(|r| r.1).collect();
            assert!(!reversed.is_empty(), "side {side}");
            let first_reversed = roomy.iter().position(|r| r.1).unwrap();
            assert!(
                roomy[first_reversed..].iter().all(|r| r.1),
                "side {side}: {roomy:?}"
            );
            assert!(
                roomy[..first_reversed]
                    .iter()
                    .any(|r| r.0.contains("Width budget reached"))
            );
            for s in spelled {
                assert!(
                    roomy[..first_reversed]
                        .iter()
                        .any(|r| r.0.contains(&s[..s.len().min(40)])),
                    "side {side}: {s} is not drawn as source"
                );
            }
        }
        crate::diffview::set_test_budgets(None);
        let pane = diff_pane(&app, 120, 60);
        assert!(pane.iter().all(|r| !r.1), "no budget spent: {pane:?}");
    }

    fn app() -> ReviewApp {
        let files = parse(MULTI).unwrap();
        // (the cockpit builds the engine's notes itself: KI-253)
        ReviewApp::from_review_with_annotations(&files, Vec::new())
    }

    fn screen(app: &ReviewApp) -> String {
        render_to_lines(app, 120, 30).join("\n")
    }

    /// Drive a real key through the full input→event path the binary uses
    /// (`event_loop` does exactly `app.handle(map_key(key))`).
    fn press(app: &mut ReviewApp, c: char) {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        app.handle(crate::input::map_key(KeyEvent::new(
            KeyCode::Char(c),
            KeyModifiers::NONE,
        )));
    }

    #[test]
    fn renders_full_height_without_panicking() {
        assert_eq!(render_to_lines(&app(), 120, 30).len(), 30);
    }

    #[test]
    fn menu_bar_is_present() {
        let out = screen(&app());
        assert!(out.contains("File"));
        assert!(out.contains("Help"));
        assert!(out.contains("deep-diff-forge"));
    }

    #[test]
    fn sidebar_lists_files_by_basename() {
        let out = screen(&app());
        assert!(out.contains("Files (ranked)"));
        assert!(out.contains("lib.rs"));
        assert!(out.contains("other.rs"));
    }

    #[test]
    fn diff_pane_shows_selected_content() {
        let out = screen(&app());
        assert!(out.contains("let new = 2;"));
        assert!(out.contains("@@"));
    }

    #[test]
    fn status_bar_shows_quit_hint() {
        assert!(screen(&app()).contains("quit"));
    }

    #[test]
    fn side_by_side_changes_the_screen() {
        let mut a = app();
        let before = screen(&a);
        a.handle(AppEvent::ToggleLayout);
        let after = screen(&a);
        assert_ne!(before, after);
        assert!(after.contains('│'));
    }

    #[test]
    fn navigating_updates_the_diff_pane() {
        let mut a = app();
        let before = screen(&a);
        a.handle(AppEvent::Next);
        assert_ne!(before, screen(&a));
    }

    #[test]
    fn help_overlay_appears_on_toggle() {
        let mut a = app();
        assert!(!screen(&a).contains("review keys"));
        a.handle(AppEvent::ToggleHelp);
        assert!(screen(&a).contains("review keys"));
    }

    #[test]
    fn malicious_path_does_not_leak_escape() {
        let evil = "--- a/x\u{1b}[2J.rs\n+++ b/x\u{1b}[2J.rs\n@@ -1,1 +1,1 @@\n-a\n+\u{1b}[2Jb\n";
        let files = parse(evil).unwrap();
        let a = ReviewApp::from_review(&files);
        let out = render_to_lines(&a, 120, 24).join("\n");
        assert!(!out.contains('\u{1b}'));
    }

    /// Bug hunt 2026-10-28, H4-09: a probe printed a space after each wide character ("界 界"),
    /// so its lines were wider than the terminal they describe.
    #[test]
    fn wide_characters_probe_as_a_terminal_shows_them() {
        let wide = "界".repeat(40);
        let files = parse(&format!(
            "--- a/w.txt\n+++ b/w.txt\n@@ -1 +1 @@\n-a\n+{wide}\n"
        ))
        .unwrap();
        let out = render_to_lines(&ReviewApp::from_review(&files), 63, 20);
        assert!(out.iter().any(|l| l.contains("界界")), "{out:#?}");
        assert!(!out.iter().any(|l| l.contains("界 界")), "{out:#?}");
        for line in &out {
            assert!(
                deep_diff_forge_projection::cell_width(line) <= 63,
                "{line:?}"
            );
        }
    }

    /// Lane TUI-W row 1 (KI-300): the probe skips the cells a symbol covers by the renderer's own
    /// count, so a halfwidth kana with its sound mark (three cells in the renderer, two in the
    /// projection's count) prints no covered blank after it, and every probe line has the
    /// frame's width.
    #[test]
    fn the_probe_skips_the_cells_the_renderer_covers() {
        let files = parse(
            "--- a/k.txt\n+++ b/k.txt\n@@ -1,2 +1,2 @@\n c\n-\u{FF76}\u{FF9E}X\n+\u{FF8A}\u{FF9F}Y\n",
        )
        .unwrap();
        let mut app = ReviewApp::from_review(&files);
        for side in [false, true] {
            if side {
                app.handle(AppEvent::ToggleLayout);
            }
            let out = render_to_lines(&app, 100, 20);
            assert!(
                out.iter().any(|l| l.contains("\u{FF76}\u{FF9E}X")),
                "side {side}: {out:#?}"
            );
            assert!(
                out.iter().any(|l| l.contains("\u{FF8A}\u{FF9F}Y")),
                "side {side}: {out:#?}"
            );
        }
    }

    #[test]
    fn empty_review_renders_safely() {
        let a = ReviewApp::new(Vec::new());
        let out = render_to_lines(&a, 80, 20);
        assert_eq!(out.len(), 20);
        assert!(out.join("\n").contains("no file"));
    }

    #[test]
    fn tiny_area_does_not_panic() {
        assert_eq!(render_to_lines(&app(), 4, 3).len(), 3);
    }

    #[test]
    fn keep_visible_scrolls_only_when_needed() {
        assert_eq!(keep_visible(3, 10), 0);
        assert_eq!(keep_visible(10, 10), 1);
        assert_eq!(keep_visible(0, 0), 0);
    }

    #[test]
    fn centered_rect_fits_inside_area() {
        let area = Rect {
            x: 0,
            y: 0,
            width: 100,
            height: 40,
        };
        let r = centered(area, 60, 18);
        assert!(r.x + r.width <= area.width);
        assert!(r.y + r.height <= area.height);
    }

    #[test]
    fn centered_rect_clamps_to_small_area() {
        let area = Rect {
            x: 0,
            y: 0,
            width: 10,
            height: 5,
        };
        let r = centered(area, 60, 18);
        assert_eq!(r.width, 10);
        assert_eq!(r.height, 5);
    }

    // --- end-to-end coverage of the "reviewed" flag, through the real key path
    //     and the full render pipeline (the binary's exact behaviour, no TTY) ---

    #[test]
    fn fresh_review_renders_no_reviewed_check() {
        assert!(
            !screen(&app()).contains('✓'),
            "nothing is reviewed in a fresh cockpit"
        );
    }

    #[test]
    fn pressing_v_marks_reviewed_and_renders_a_check() {
        let mut a = app();
        press(&mut a, 'v');
        assert!(
            screen(&a).contains('✓'),
            "v should mark the file reviewed and the sidebar should render a check"
        );
    }

    #[test]
    fn pressing_space_also_marks_reviewed() {
        let mut a = app();
        press(&mut a, ' ');
        assert!(screen(&a).contains('✓'), "Space is an alias for v");
    }

    #[test]
    fn marking_every_file_renders_one_check_per_file() {
        let mut a = app();
        let n = a.file_count();
        for _ in 0..n {
            press(&mut a, 'v'); // mark + advance; advance clamps on the last file
        }
        assert_eq!(
            screen(&a).matches('✓').count(),
            n,
            "every reviewed file shows exactly one check"
        );
    }

    #[test]
    fn status_bar_shows_viewed_progress_in_a_wide_frame() {
        let mut a = app();
        // A wide frame so the right-aligned state is not truncated.
        let before = render_to_lines(&a, 200, 30).join("\n");
        assert!(before.contains("viewed:0/2"), "fresh progress is 0 of 2");
        press(&mut a, 'v');
        let after = render_to_lines(&a, 200, 30).join("\n");
        assert!(
            after.contains("viewed:1/2"),
            "marking one updates the count"
        );
    }

    #[test]
    fn reviewed_check_survives_navigation() {
        let mut a = app();
        press(&mut a, 'v'); // mark file 0; selection advances to file 1
        press(&mut a, 'k'); // Prev → back to file 0
        press(&mut a, 'j'); // Next → forward to file 1
        assert!(
            screen(&a).contains('✓'),
            "reviewed state is sticky across navigation re-renders"
        );
    }

    #[test]
    fn unmarking_clears_the_only_check() {
        let mut a = app();
        press(&mut a, 'v'); // mark file 0 (advance to 1)
        assert!(screen(&a).contains('✓'));
        press(&mut a, 'k'); // back to file 0
        press(&mut a, 'v'); // un-mark file 0
        assert!(
            !screen(&a).contains('✓'),
            "un-marking the only reviewed file removes the check"
        );
    }

    #[test]
    fn help_overlay_lists_the_reviewed_binding() {
        let mut a = app();
        press(&mut a, '?'); // ToggleHelp
        assert!(
            screen(&a).contains("reviewed"),
            "the help card documents the reviewed key"
        );
    }

    #[test]
    fn viewed_key_is_inert_while_palette_is_open() {
        let mut a = app();
        press(&mut a, ':'); // open the palette (modal)
        press(&mut a, 'v'); // routed to the palette, not the review
        // Close the palette and confirm nothing was marked.
        press(&mut a, ':');
        assert!(
            !screen(&a).contains('✓'),
            "the reviewed toggle must not fire under an open overlay"
        );
    }

    /// A review of `n` one-line changes, `f00.txt` onward, all in one directory.
    fn many(n: usize) -> ReviewApp {
        let mut src = String::new();
        for i in 0..n {
            let _ = writeln!(
                src,
                "--- a/f{i:02}.txt\n+++ b/f{i:02}.txt\n@@ -1,1 +1,1 @@\n-old{i:02}\n+new{i:02}"
            );
        }
        ReviewApp::from_review(&parse(&src).unwrap())
    }

    fn click(app: &mut ReviewApp, width: u16, height: u16, column: u16, row: u16) {
        use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
        let hits = HitMap::of(app, Rect::new(0, 0, width, height));
        let down = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::NONE,
        };
        app.handle(crate::input::map_mouse(down, &hits));
    }

    fn selected_path(app: &ReviewApp) -> String {
        app.selected_file().unwrap().path.clone()
    }

    /// Bug hunt 2026-11-01: after `G` scrolled the tree, a click on the row showing `f23.txt`
    /// selected `f02.txt`, the row at that height of the unscrolled tree.
    #[test]
    fn a_click_on_a_scrolled_tree_selects_the_file_shown_there() {
        let mut a = many(40);
        a.handle(AppEvent::Bottom);
        let frame = render_to_lines(&a, 120, 24);
        let row = frame
            .iter()
            .position(|line| line.contains("M f23.txt"))
            .expect("f23 is on screen after G");
        click(&mut a, 120, 24, 5, u16::try_from(row).unwrap());
        assert_eq!(selected_path(&a), "f23.txt");
        // Every visible file row selects the file it shows.
        for (row, line) in frame.iter().enumerate().skip(2).take(21) {
            let Some(at) = line.find(" f") else { continue };
            let name = &line[at + 1..at + 8];
            if !name.starts_with('f') || name.as_bytes()[3] != b'.' {
                continue;
            }
            a.handle(AppEvent::Bottom);
            click(&mut a, 120, 24, 5, u16::try_from(row).unwrap());
            assert_eq!(selected_path(&a), name, "row {row}: {line}");
        }
    }

    /// Bug hunt 2026-11-01: at 80 columns the tree is 25 columns wide, and a click at column 35,
    /// inside the diff, changed the selection; at 200 columns a click on the tree at column 50
    /// focused the diff instead of selecting a file.
    #[test]
    fn a_click_lands_in_the_pane_drawn_at_that_column() {
        let mut a = many(40);
        for _ in 0..5 {
            a.handle(AppEvent::Next);
        }
        let before = selected_path(&a);
        click(&mut a, 80, 24, 35, 5);
        assert_eq!(selected_path(&a), before);
        assert_eq!(a.focus(), Focus::Diff);

        let mut wide = many(40);
        let frame = render_to_lines(&wide, 200, 24);
        let row = frame.iter().position(|l| l.contains("M f03.txt")).unwrap();
        click(&mut wide, 200, 24, 50, u16::try_from(row).unwrap());
        assert_eq!(selected_path(&wide), "f03.txt");
        assert_eq!(wide.focus(), Focus::Sidebar);
    }

    #[test]
    fn borders_and_the_status_bar_are_not_click_targets() {
        let mut a = many(40);
        a.handle(AppEvent::FocusDiff);
        let before = selected_path(&a);
        for (column, row) in [(0, 5), (5, 1), (5, 23), (60, 23), (130, 5), (5, 30)] {
            click(&mut a, 120, 24, column, row);
            assert_eq!(selected_path(&a), before, "({column}, {row})");
            assert_eq!(a.focus(), Focus::Diff, "({column}, {row})");
        }
    }

    /// Review 2026-11-01: the hit map used the diff pane's whole rectangle, so a click on the
    /// diff pane's border focused the diff, though a click on any border should do nothing.
    #[test]
    fn the_diff_panes_border_is_not_a_click_target() {
        let area = Rect::new(0, 0, 120, 24);
        let diff = Panes::of(area).diff;
        let hits = HitMap::of(&many(3), area);
        let (left, right) = (diff.x, diff.right() - 1);
        let (top, bottom) = (diff.y, diff.bottom() - 1);
        for column in left..=right {
            assert_eq!(hits.hit(column, top), Hit::Nothing, "top ({column}, {top})");
            assert_eq!(
                hits.hit(column, bottom),
                Hit::Nothing,
                "bottom ({column}, {bottom})"
            );
        }
        for row in top..=bottom {
            assert_eq!(hits.hit(left, row), Hit::Nothing, "left ({left}, {row})");
            assert_eq!(hits.hit(right, row), Hit::Nothing, "right ({right}, {row})");
        }
        assert_eq!(hits.hit(left + 1, top + 1), Hit::Diff);
        assert_eq!(hits.hit(right - 1, bottom - 1), Hit::Diff);
    }

    #[test]
    fn hit_map_measures_from_its_area() {
        let a = many(3);
        let hits = HitMap::of(&a, Rect::new(4, 3, 120, 24));
        assert_eq!(hits.hit(4, 3), Hit::Menu(0));
        assert_eq!(hits.hit(10, 3), Hit::Menu(6));
        assert_eq!(hits.hit(6, 5), Hit::TreeRow(0));
        assert_eq!(hits.hit(6, 7), Hit::TreeRow(2));
        assert_eq!(hits.hit(4, 5), Hit::Nothing);
        assert_eq!(hits.hit(100, 10), Hit::Diff);
        assert_eq!(hits.hit(2, 10), Hit::Nothing);
    }

    /// Bug hunt 2026-11-01: the diff pane scrolled through ratatui's `u16` offset, so a file
    /// whose section started past document row 65,535 was never shown: selecting it drew rows
    /// of the file before it under its title.
    #[test]
    fn a_file_past_row_65535_is_shown_when_selected() {
        let n = 70_000;
        let mut src = format!("--- /dev/null\n+++ b/a_big.txt\n@@ -0,0 +1,{n} @@\n");
        for i in 0..n {
            let _ = writeln!(src, "+bigline {i}");
        }
        src.push_str(
            "--- a/z_small.txt\n+++ b/z_small.txt\n@@ -1,1 +1,1 @@\n-SMALL_OLD_MARKER\n+SMALL_NEW_MARKER\n",
        );
        let mut a = ReviewApp::from_review(&parse(&src).unwrap());
        a.handle(AppEvent::Next);
        let out = render_to_lines(&a, 120, 24).join("\n");
        assert!(out.contains("review · 2/2 files"), "{out}");
        assert!(out.contains("z_small.txt  [modified]"), "{out}");
        assert!(out.contains("SMALL_OLD_MARKER"), "{out}");
        assert!(out.contains("SMALL_NEW_MARKER"), "{out}");
        assert!(!out.contains("bigline"), "{out}");
        // Scrolling down from the big file's start reaches its rows past 65,535 too.
        let mut big = ReviewApp::from_review(&parse(&src).unwrap());
        for _ in 0..66_000 {
            big.handle(AppEvent::ScrollDown);
        }
        let shown: Vec<usize> = render_to_lines(&big, 120, 24)
            .iter()
            .filter_map(|l| l.split("bigline ").nth(1))
            .filter_map(|n| n.split_whitespace().next()?.parse().ok())
            .collect();
        assert!(shown.len() > 10, "{shown:?}");
        assert!(shown.iter().all(|&n| n > 65_900), "{shown:?}");
    }

    /// The tree scrolls without the `u16` cap as well: its offset is a row of the whole tree,
    /// and only the rows in the window are built.
    #[test]
    fn tree_offsets_are_not_capped_and_the_window_is_exact() {
        assert_eq!(keep_visible(70_000, 20), 69_981);
        let a = many(10);
        let window = crate::tree::tree_window(&a, &a.theme().palette(), 3..5);
        let text: Vec<String> = window
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert_eq!(text.len(), 2, "{text:?}");
        assert!(
            text[0].contains("f02.txt") && text[1].contains("f03.txt"),
            "{text:?}"
        );
    }

    #[test]
    fn panel_scrolls_by_its_offset() {
        use crate::command::Command;
        let mut a = many(30);
        let rank = Command::all()
            .iter()
            .position(|c| *c == Command::Rank)
            .unwrap();
        a.handle(AppEvent::OpenPalette);
        for _ in 0..rank {
            a.handle(AppEvent::Next);
        }
        a.handle(AppEvent::Select);
        assert_eq!(a.overlay(), Overlay::Panel);
        let top = render_to_lines(&a, 120, 24);
        a.handle(AppEvent::ScrollDown);
        a.handle(AppEvent::ScrollDown);
        let scrolled = render_to_lines(&a, 120, 24);
        // The panel's third row is now its first.
        let body = |row: &str| row.chars().skip(5).take(100).collect::<String>();
        assert_ne!(body(&top[3]), body(&top[5]), "{top:#?}");
        assert_eq!(body(&scrolled[3]), body(&top[5]), "{top:#?}\n{scrolled:#?}");
    }

    /// The panel counts a line's rows without wrapping it; the count is what wrapping gives.
    #[test]
    fn panel_rows_is_the_wrapped_row_count() {
        let mut lines: Vec<String> = (0..50).map(|n| "x".repeat(n)).collect();
        lines.extend([
            "a\tb".into(),
            "界界界".into(),
            "\u{1b}[2Jab".into(),
            "é".into(),
            "    ".into(),
            "  界界界".into(),
            "    \u{1b}[2Jab".into(),
        ]);
        lines.extend((0..30).map(|n| format!("    {}", "y".repeat(n))));
        for line in &lines {
            for (width, hang) in (1..20).flat_map(|w| [(w, 0), (w, 2)]) {
                let pieces = panel_pieces(line, width, hang);
                assert_eq!(
                    panel_rows(line, width, hang),
                    pieces.len(),
                    "{line:?} at {width}, hang {hang}"
                );
                assert!(
                    pieces
                        .iter()
                        .all(|p| deep_diff_forge_projection::cell_width(p) <= width),
                    "{line:?} at {width}: {pieces:?}"
                );
            }
        }
    }

    /// The panel shows the same rows whether it is built whole or by its window: every offset
    /// of a long output with wrapped lines.
    #[test]
    fn the_panel_window_is_the_whole_panel_from_its_offset() {
        let mut a = many(3);
        a.handle(AppEvent::OpenPalette);
        a.handle(AppEvent::Select);
        let long: Vec<String> = (0..40)
            .map(|i| format!("{i:02} {}", "word ".repeat(i % 7 * 9)))
            .collect();
        a.set_panel_for_test(crate::command::CommandOutput {
            title: "t".into(),
            lines: long.clone(),
        });
        let tall = render_to_lines(&a, 60, 400);
        let whole: Vec<String> = tall
            .iter()
            .map(|r| r.chars().skip(5).take(50).collect())
            .collect();
        let first = whole.iter().position(|r| r.starts_with("00 ")).unwrap();
        let body = |frame: &[String]| -> Vec<String> {
            frame
                .iter()
                .map(|r| r.chars().skip(5).take(50).collect())
                .collect()
        };
        let top = body(&render_to_lines(&a, 60, 24))
            .iter()
            .position(|r| r.starts_with("00 "))
            .unwrap();
        for scroll in 0..30 {
            let shown = body(&render_to_lines(&a, 60, 24));
            for k in 0..10 {
                assert_eq!(
                    shown[top + k],
                    whole[first + scroll + k],
                    "scroll {scroll}, row {k}"
                );
            }
            a.handle(AppEvent::ScrollDown);
        }
    }

    /// Lane TUI, TUI-05: building the cockpit, and drawing a frame, each grow linearly in files
    /// and directories. 15,000 files in 15,000 directories took 1.3 s for one frame: the tree's
    /// grouping scanned every group for every file, three times a frame, and the start matched
    /// each ranked file, and each file's engine notes, by a linear search. The check is a ratio
    /// of two sizes (the best of three runs each), not wall seconds, and it times the start and
    /// the frames apart, the patch's parse and the ranking (the graph crate's, linear) outside
    /// both, so a quadratic step is not hidden under them: sixteen times the files give about 16
    /// for linear work and about 256 for quadratic; the bound is 48.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "a ratio of two measured times is the property; no absolute time is asserted"
    )]
    fn the_start_and_a_frame_grow_linearly_in_files_and_directories() {
        fn patch(n: usize) -> String {
            let mut src = String::new();
            for i in 0..n {
                let _ = write!(
                    src,
                    "--- a/d{i:05}/f.rs\n+++ b/d{i:05}/f.rs\n@@ -1,1 +1,1 @@\n-a\n+b\n"
                );
            }
            src
        }
        /// The best of three (start, two frames with a key between them).
        fn best(n: usize) -> (std::time::Duration, std::time::Duration) {
            let files = parse(&patch(n)).unwrap();
            let ranked = deep_diff_forge_graph::rank(&files);
            let mut start = std::time::Duration::MAX;
            let mut frames = std::time::Duration::MAX;
            for _ in 0..3 {
                let ranking = ranked.clone();
                let t0 = std::time::Instant::now();
                let notes = crate::notes::engine_annotations(&files, &ranking);
                let mut app = ReviewApp::from_ranked(&files, ranking, notes);
                start = start.min(t0.elapsed());
                let t1 = std::time::Instant::now();
                assert_eq!(render_to_lines(&app, 120, 40).len(), 40);
                app.handle(AppEvent::Next);
                assert_eq!(render_to_lines(&app, 120, 40).len(), 40);
                frames = frames.min(t1.elapsed());
            }
            (start, frames)
        }
        let ((start_small, frames_small), (start_large, frames_large)) =
            (best(1_000), best(16_000));
        for (what, small, large) in [
            ("the start", start_small, start_large),
            ("two frames", frames_small, frames_large),
        ] {
            let ratio = large.as_secs_f64() / small.as_secs_f64().max(1e-9);
            eprintln!("{what}: {small:?} -> {large:?}, {ratio:.1}x for 16x the files");
            assert!(
                ratio < 48.0,
                "{what}: 16x the files took {ratio:.1}x the time ({small:?} -> {large:?})"
            );
        }
    }

    /// The engine heading an agent's body tries to put in the `notes` panel.
    const FORGED: &str = "system · grounded · src/lib.rs";

    /// The `notes` panel open over the engine's own note and agent findings whose bodies aim the
    /// forged heading at the panel widths of 80, 100 and 140 columns, and how many notes it lists.
    fn forged_heading_panel() -> (ReviewApp, usize) {
        use deep_diff_forge_agent::findings::{annotations, verify};
        use deep_diff_forge_projection::cell_width;
        let patch = "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,2 @@\n fn k() {}\n-pub fn a() {}\n+pub fn b() {}\n";
        let files = parse(patch).unwrap();
        let mut notes =
            crate::notes::engine_annotations(&files, &deep_diff_forge_graph::rank(&files));
        assert_eq!(notes.len(), 1, "the control: the engine's own note");
        let heading = FORGED;
        let tail = "    Public API surface — review first.";
        let widths = [70_usize, 90, 130];
        // The body line is `    [high] T<i> (new line 2) — <body>`; a segment that starts a row
        // with the forged heading after `lead` cells of the row before it.
        let segment = |lead: usize, row: usize| {
            format!(
                "{}{heading}{}",
                " ".repeat(row.saturating_sub(lead)),
                " ".repeat(row.saturating_sub(cell_width(heading)))
            )
        };
        let mut bodies = Vec::new();
        for (i, &w) in widths.iter().enumerate() {
            let prefix = cell_width(&format!("    [high] T{i} (new line 2) — ."));
            // Wrapped at the whole width with no indent (0.11.1 and w112TUI-1) ...
            bodies.push(format!(".{}{tail}", segment(prefix % w, w)));
            // ... and at the width less the body's indent.
            bodies.push(format!(
                ".{}{tail}",
                segment((prefix - 4) % (w - 4) + 4, w - 4)
            ));
        }
        let several: String = widths.iter().map(|&w| segment(0, w)).collect();
        bodies.push(format!(".{several}{tail}"));
        let lines: Vec<String> = bodies
            .iter()
            .enumerate()
            .map(|(i, body)| {
                format!(
                    r#"{{"agent":"bot","severity":"high","title":"T{i}","body":{body:?},"path":"src/lib.rs","line":2}}"#
                )
            })
            .collect();
        let seal = deep_diff_forge_core::sha256_hex(patch.as_bytes());
        let verdict = verify(&files, &seal, lines.iter().map(String::as_str));
        assert_eq!(
            verdict.accepted.len(),
            bodies.len(),
            "{:?}",
            verdict.refused
        );
        let engine = notes.len();
        notes.extend(annotations(&verdict.accepted, &files));
        let count = notes.len();
        let mut app = ReviewApp::from_review_with_annotations(&files, notes.split_off(engine));
        let notes_index = Command::all()
            .iter()
            .position(|c| *c == Command::Notes)
            .unwrap();
        app.handle(AppEvent::OpenPalette);
        for _ in 0..notes_index {
            app.handle(AppEvent::Next);
        }
        app.handle(AppEvent::Select);
        (app, count)
    }

    /// Lane TUI round 2, row 1 (TUI-CL-H1): no row of a note's body in the `notes` panel begins
    /// where headings begin, at any panel width and scroll, and each heading takes its colour from
    /// its grounding level. The members are agent findings whose bodies pad the forged heading
    /// `system · grounded · src/lib.rs` to the panel widths of 80, 100 and 140 columns (the
    /// reviewer's shape, for the panel's wrapping before and after the fix), and one body aimed
    /// at all three widths at once; the engine's real note is the control. Before the fix the
    /// panel showed a second `system · grounded · src/lib.rs` row at the heading column, in the
    /// heading's colour (every row was one colour).
    #[test]
    fn no_body_row_of_the_notes_panel_begins_where_headings_begin() {
        let (app, count) = forged_heading_panel();
        let heading = FORGED;
        let palette = app.theme().palette();
        let is_heading = |row: &str| {
            ["system · ", "agent · ", "human · "]
                .iter()
                .any(|s| row.starts_with(s))
                && [
                    " · grounded · ",
                    " · ungrounded · ",
                    " · partially_grounded · ",
                ]
                .iter()
                .any(|l| row.contains(l))
        };
        for cols in [80_usize, 100, 140] {
            let inner = cols - 10;
            let (whole, total, _) = panel_window(
                app.panel(),
                app.panel_marks(),
                &palette,
                inner,
                0,
                usize::MAX,
            );
            assert_eq!(whole.len(), total);
            let rows: Vec<String> = whole
                .iter()
                .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect();
            let headings: Vec<usize> = (0..rows.len()).filter(|&r| is_heading(&rows[r])).collect();
            assert_eq!(headings.len(), count, "at {cols} columns: {rows:#?}");
            for &r in &headings {
                let want = if rows[r].starts_with(heading) {
                    palette.grounded
                } else {
                    palette.ungrounded
                };
                assert_eq!(whole[r].spans[0].style.fg, Some(want), "{}", rows[r]);
            }
            // Scrolled, the window is the same rows from its offset.
            for scroll in (0..total).step_by(5) {
                let (window, _, offset) =
                    panel_window(app.panel(), app.panel_marks(), &palette, inner, scroll, 12);
                let shown: Vec<String> = window
                    .iter()
                    .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
                    .collect();
                assert_eq!(
                    shown[..],
                    rows[offset..(offset + 12).min(total)],
                    "scroll {scroll}"
                );
            }
        }
    }

    /// The `notes` panel open over agent findings on files whose patch paths pad the forged
    /// heading to the panel's width for 80, 100 and 140 columns (for a note headed by `agent ·
    /// ungrounded ·` and for one headed by `system · grounded ·`), and the engine's notes on those
    /// files; and how many notes it lists.
    fn padded_path_panel() -> (ReviewApp, usize) {
        use deep_diff_forge_agent::findings::{annotations, verify};
        use deep_diff_forge_projection::cell_width;
        let mut patch = String::new();
        let mut paths = Vec::new();
        for (i, inner) in [70_usize, 90, 130].into_iter().enumerate() {
            for (j, head) in ["agent · ungrounded · ", "system · grounded · "]
                .into_iter()
                .enumerate()
            {
                let name = format!("src/x{i}{j}.rs");
                let pad = inner - cell_width(&format!("{head}{name}"));
                let padded = format!("{name}{}{FORGED}", " ".repeat(pad));
                let quoted = padded.replace('·', "\\302\\267");
                let _ = write!(
                    patch,
                    "--- \"a/{quoted}\"\n+++ \"b/{quoted}\"\n@@ -1,2 +1,2 @@\n fn k() {{}}\n-pub fn a() {{}}\n+pub fn b() {{}}\n"
                );
                paths.push(padded);
            }
        }
        let files = parse(&patch).unwrap();
        let mut notes =
            crate::notes::engine_annotations(&files, &deep_diff_forge_graph::rank(&files));
        let lines: Vec<String> = paths
            .iter()
            .map(|path| {
                format!(
                    r#"{{"agent":"bot","severity":"high","title":"T","body":"Public API surface — review first.","path":{path:?},"line":2}}"#
                )
            })
            .collect();
        let seal = deep_diff_forge_core::sha256_hex(patch.as_bytes());
        let verdict = verify(&files, &seal, lines.iter().map(String::as_str));
        assert_eq!(verdict.accepted.len(), paths.len(), "{:?}", verdict.refused);
        let engine = notes.len();
        notes.extend(annotations(&verdict.accepted, &files));
        let count = notes.len();
        let mut app = ReviewApp::from_review_with_annotations(&files, notes.split_off(engine));
        let notes_index = Command::all()
            .iter()
            .position(|c| *c == Command::Notes)
            .unwrap();
        app.handle(AppEvent::OpenPalette);
        for _ in 0..notes_index {
            app.handle(AppEvent::Next);
        }
        app.handle(AppEvent::Select);
        (app, count)
    }

    /// Lane TUI closing, row 2 (TUI-CL-M4): a heading's own wrap cannot put a row in heading form
    /// at the heading column: its continuation rows hang two cells in. Members: patch paths
    /// padded so that, at 80, 100 and 140 columns, the heading's second row would begin
    /// `system · grounded · src/lib.rs`, for an agent's heading and for the engine's heading of
    /// the same kind of file. At every width the rows in heading form at the heading column are
    /// exactly the notes. Before, each such path added one.
    #[test]
    fn a_heading_wrap_never_stands_at_the_heading_column() {
        let (app, count) = padded_path_panel();
        let palette = app.theme().palette();
        let is_heading = |row: &str| {
            ["system · ", "agent · ", "human · "]
                .iter()
                .any(|s| row.starts_with(s))
                && [
                    " · grounded · ",
                    " · ungrounded · ",
                    " · partially_grounded · ",
                ]
                .iter()
                .any(|l| row.contains(l))
        };
        for cols in [80_usize, 100, 140] {
            let (whole, _, _) = panel_window(
                app.panel(),
                app.panel_marks(),
                &palette,
                cols - 10,
                0,
                usize::MAX,
            );
            let rows: Vec<String> = whole
                .iter()
                .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect();
            let headings = rows.iter().filter(|r| is_heading(r)).count();
            assert_eq!(headings, count, "at {cols} columns: {rows:#?}");
            assert!(
                rows.iter()
                    .any(|r| r.starts_with("  ") && r.trim_start().starts_with(FORGED)),
                "the padded path still reads, hung in: {rows:#?}"
            );
        }
    }
}
