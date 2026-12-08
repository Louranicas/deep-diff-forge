//! One width for the terminal cockpit: the cells the renderer paints (lane TUI-W, register KI-300).
//!
//! Before 0.11.3 the cockpit measured its text with `deep_diff_forge_projection` (unicode-width, the
//! whole string at a time) and ratatui painted it with its own `CellWidth`, one grapheme at a time.
//! The two disagree for U+FF9E and U+FF9F (ratatui adds a cell for each) and for unicode-width's
//! string ligatures (Arabic lam with alef, Lisu tone pairs, Tifinagh with its joiner), which the
//! projection counts as fewer cells than the renderer paints: side by side the divider and the
//! right side moved right, and a row's last cell was cut by the renderer where the cockpit counted
//! it as shown. Here every width the cockpit computes is the renderer's: ratatui's own
//! [`CellWidth`] of each grapheme, a grapheme holding a control character counting nothing (the
//! renderer drops it) and a zero-width grapheme nothing (the renderer skips it), by reading
//! ratatui-core 0.1.2 `text/span.rs` (`styled_graphemes`), ratatui-widgets 0.3.2 `paragraph.rs`
//! (`render_line`) and `reflow.rs` (`LineTruncator`). The renderer segments each span on its own;
//! [`crate::paint`] gives every span whole graphemes, so the segmentation here is the renderer's.
//! The projection crate is unchanged: the flat layouts measure as before.

use deep_diff_forge_projection::expand_tabs;
use ratatui::buffer::CellWidth;
use unicode_segmentation::UnicodeSegmentation;

/// The cells the renderer paints for one grapheme.
#[must_use]
pub(crate) fn grapheme_cells(grapheme: &str) -> usize {
    if grapheme.contains(char::is_control) {
        0
    } else {
        usize::from(grapheme.cell_width())
    }
}

/// The cells the renderer paints for `text`, a span's or a row's (tabs not expanded: a raw tab is a
/// control character and paints nothing).
#[must_use]
pub(crate) fn drawn_width(text: &str) -> usize {
    // ASCII without segmenting it: every grapheme of ASCII text is one byte (the renderer's one
    // cell), but `\r\n`, which holds control characters (nothing); so a byte is a cell unless it
    // is a control character. The notes judged on every pair of every frame are ASCII.
    if text.is_ascii() {
        return text.bytes().filter(|b| !b.is_ascii_control()).count();
    }
    text.graphemes(true).map(grapheme_cells).sum()
}

/// [`drawn_width`], counted only until it passes `limit` (it then returns a number over `limit`):
/// a pad needs only to know whether the text fills its cells, and an unwrapped row's text is the
/// whole line.
#[must_use]
pub(crate) fn drawn_width_past(text: &str, limit: usize) -> usize {
    if text.is_ascii() {
        return drawn_width(text);
    }
    let mut used = 0;
    for grapheme in text.graphemes(true) {
        used += grapheme_cells(grapheme);
        if used > limit {
            break;
        }
    }
    used
}

/// The longest prefix of already-safe text that the renderer paints in `width` cells, without
/// splitting a grapheme and without padding; tabs expanded first (as `projection::clip_cells`, in
/// the renderer's cells).
#[must_use]
pub(crate) fn drawn_clip(text: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for grapheme in expand_tabs(text).graphemes(true) {
        let cells = grapheme_cells(grapheme);
        if used + cells > width {
            break;
        }
        out.push_str(grapheme);
        used += cells;
    }
    out
}

/// Already-safe text cut and padded to exactly `width` painted cells (as `projection::fit_cells`,
/// in the renderer's cells: the pad is counted per grapheme, never by a whole-string width).
#[must_use]
pub(crate) fn drawn_fit(text: &str, width: usize) -> String {
    let mut out = drawn_clip(text, width);
    let used = drawn_width(&out);
    out.push_str(&" ".repeat(width.saturating_sub(used)));
    out
}

/// The rows already-safe text wraps into at `width` painted cells (as `projection::wrap_cells`, in
/// the renderer's cells): a grapheme wider than the row becomes `?`; tabs expanded first; at least
/// one row.
#[must_use]
pub(crate) fn drawn_wrap(text: &str, width: usize) -> Vec<String> {
    DrawnChunks::new(&expand_tabs(text), width).collect()
}

/// The rows of [`drawn_wrap`], one at a time (lane TUI-W row 4: the pane takes only the rows in its
/// window, and no line's rows are built whole). The text must already have its tabs expanded.
pub(crate) struct DrawnChunks<'a> {
    graphemes: unicode_segmentation::Graphemes<'a>,
    width: usize,
    pending: Option<&'a str>,
    given: usize,
    done: bool,
}

impl<'a> DrawnChunks<'a> {
    pub(crate) fn new(text: &'a str, width: usize) -> Self {
        Self {
            graphemes: text.graphemes(true),
            width: width.max(1),
            pending: None,
            given: 0,
            done: false,
        }
    }
}

// The rows `DrawnChunks` made on this thread (lane TUI-W row 4: its member counts them).
#[cfg(test)]
thread_local! {
    pub(crate) static CHUNKS_MADE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Iterator for DrawnChunks<'_> {
    type Item = String;

    fn next(&mut self) -> Option<String> {
        #[cfg(test)]
        CHUNKS_MADE.with(|made| made.set(made.get() + 1));
        if self.done {
            return None;
        }
        let mut row = String::new();
        let mut used = 0;
        loop {
            let Some(grapheme) = self.pending.take().or_else(|| self.graphemes.next()) else {
                self.done = true;
                // The last row, or the one empty row of an empty text.
                return (!row.is_empty() || self.given == 0).then(|| {
                    self.given += 1;
                    row
                });
            };
            let cells = grapheme_cells(grapheme);
            if used + cells > self.width && !row.is_empty() {
                self.pending = Some(grapheme);
                self.given += 1;
                return Some(row);
            }
            if cells > self.width {
                row.push('?');
                used += 1;
            } else {
                row.push_str(grapheme);
                used += cells;
            }
        }
    }
}

/// How many rows [`drawn_wrap`] gives, counted without building them; text of ASCII alone (after
/// `display_safe`, one cell a byte, a tab four) without segmenting it.
#[must_use]
pub(crate) fn drawn_row_count(text: &str, width: usize) -> usize {
    if text.is_ascii() {
        let tabs = text.bytes().filter(|&b| b == b'\t').count();
        let cells = text.len() + 3 * tabs;
        return cells.div_ceil(width.max(1)).max(1);
    }
    DrawnChunks::new(&expand_tabs(text), width).count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{AppEvent, ReviewApp};
    use deep_diff_forge_patch::parse;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    /// The library versions the one width was measured on (lane TUI-W, the full sweep of every
    /// scalar value): a change of any of them changes what the renderer paints, so the reference, the
    /// memo's identity and the measurements are void until the sweep is run again.
    const MEASURED_ON: [(&str, &str); 4] = [
        ("ratatui-core", "0.1.2"),
        ("ratatui-widgets", "0.3.2"),
        ("unicode-width", "0.2.3"),
        ("unicode-segmentation", "1.13.3"),
    ];

    /// The renderer's own reading of a few graphemes, as measured by the lane's sweep (the
    /// renderer's function, not a reference for the cockpit: the frame members below are).
    #[test]
    fn the_one_width_is_the_renderers() {
        assert_eq!(drawn_width("\u{FF76}\u{FF9E}"), 3);
        assert_eq!(drawn_width("\u{FF9E}"), 2);
        assert_eq!(drawn_width("\u{644}\u{627}"), 2);
        assert_eq!(drawn_width("\u{A4F9}\u{A4FC}"), 2);
        assert_eq!(drawn_width("\u{2D4F}\u{2D7F}\u{2D3E}"), 3);
        assert_eq!(drawn_width("\u{301}"), 0);
        assert_eq!(drawn_width("e\u{301}"), 1);
        assert_eq!(drawn_width("界"), 2);
        assert_eq!(drawn_width("a\tb"), 2);
        assert_eq!(drawn_fit("\u{FF76}\u{FF9E}X", 6), "\u{FF76}\u{FF9E}X  ");
        assert_eq!(drawn_clip("\u{FF76}\u{FF9E}X", 3), "\u{FF76}\u{FF9E}");
        assert_eq!(drawn_wrap("", 4), [""]);
        assert_eq!(drawn_wrap("界界界", 1), ["?", "?", "?"]);
        assert_eq!(drawn_wrap("ab\tc", 3), ["ab ", "   ", "c"]);
        // The ASCII count is the segmenting count.
        for text in ["", "a b", "a\tb", "\r\n", "x\r\ny", "\u{1b}[0m", "\u{7f}z"] {
            assert_eq!(
                drawn_width(text),
                text.graphemes(true).map(grapheme_cells).sum::<usize>(),
                "{text:?}"
            );
        }
        assert_eq!(drawn_width_past("界界界界", 3), 4);
        assert_eq!(drawn_width_past("界界", 9), 4);
        for (text, width) in [
            ("", 3),
            ("abcdefg", 3),
            ("a\u{FF9E}b\u{FF9E}", 2),
            ("界a", 1),
        ] {
            assert_eq!(
                drawn_row_count(text, width),
                drawn_wrap(text, width).len(),
                "{text:?}"
            );
        }
    }

    /// Register KI-300's version member (Vesper, additional row 6): the one width, its sweep and
    /// the classes the lane measured are the renderer's of these library versions. A change of any
    /// of them in `Cargo.lock` fails here until the full sweep has been run again on the new
    /// versions and these pins moved with its log.
    #[test]
    fn the_width_reference_names_its_library_versions() {
        let lock = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
        )
        .expect("the workspace's Cargo.lock");
        for (name, version) in MEASURED_ON {
            let found: Vec<&str> = lock
                .split("[[package]]")
                .filter(|p| p.contains(&format!("\nname = \"{name}\"\n")))
                .filter_map(|p| p.split("\nversion = \"").nth(1)?.split('"').next())
                .collect();
            assert_eq!(
                found,
                [version],
                "{name} is {found:?} in Cargo.lock, the one width was measured on {version}: run the \
                 full sweep (cargo test --release -p deep-diff-forge-tui -- --ignored \
                 every_scalar_is_drawn_where_the_cockpit_counts_it) and move cells::MEASURED_ON"
            );
        }
    }

    /// One frame of removed and context lines `-<ctx><c>]` / ` <ctx><c>]`, side by side, fold off,
    /// read from the buffer cell by cell, every column (no width function reads the frame).
    fn frame(lines: &[String], cols: u16) -> Vec<Vec<String>> {
        let mut patch = format!(
            "--- a/x.txt\n+++ b/x.txt\n@@ -1,{n} +1,{n} @@\n ab]\n",
            n = lines.len() + 2
        );
        for l in lines {
            patch.push(' ');
            patch.push_str(l);
            patch.push('\n');
        }
        // A hunk must change a line (the parser refuses one that does not).
        patch.push_str("-end\n+end.\n");
        let files = parse(&patch).unwrap_or_else(|e| panic!("{e}: {patch:?}"));
        let mut app = ReviewApp::from_review(&files);
        app.handle(AppEvent::ToggleLayout);
        app.handle(AppEvent::ToggleFold);
        let rows = u16::try_from(lines.len()).unwrap() + 60;
        let mut terminal = Terminal::new(TestBackend::new(cols, rows)).unwrap();
        terminal.draw(|out| crate::ui::render(out, &app)).unwrap();
        let buf = terminal.backend().buffer();
        (0..rows)
            .map(|y| {
                (0..cols)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect()
            })
            .collect()
    }

    /// The frame member of the one width: in a frame of context rows, each `<ctx><c>]` drawn on
    /// both sides, (1) the divider of every row stands in the control row's column, (2) each side's
    /// `]` stands as many columns after its own marker as the other side's, and (3) the right
    /// side's `]` is inside the pane. Every expectation is read from the frame. Returns the rows
    /// checked; panics naming the scalar.
    fn sides_agree(scalars: &[char], ctx: &str) -> usize {
        let cols = 120;
        let lines: Vec<String> = scalars.iter().map(|c| format!("{ctx}{c}]")).collect();
        let drawn = frame(&lines, cols);
        // The control row ` ab]`: its markers, its `]`s, its divider.
        let find = |row: &[String]| -> Option<(usize, usize)> {
            let starts: Vec<usize> = (1..row.len().saturating_sub(4))
                .filter(|&x| {
                    row[x - 1] == " " && row[x] == "a" && row[x + 1] == "b" && row[x + 2] == "]"
                })
                .collect();
            (starts.len() == 2).then(|| (starts[0], starts[1]))
        };
        let control = drawn
            .iter()
            .find(|r| find(r).is_some())
            .expect("the control row");
        let (left, right) = find(control).unwrap();
        let divider = (left..right)
            .find(|&x| control[x] == "│")
            .expect("the control row's divider");
        let mut checked = 0;
        for row in &drawn {
            // A data row: the marker column of the left side holds a blank and the cell before the
            // text the line number's last digit or a blank; read the line number's digits.
            let digits: String = row[..left.saturating_sub(3)]
                .iter()
                .rev()
                .take_while(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_digit())
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .map(String::as_str)
                .collect();
            let Ok(number) = digits.parse::<usize>() else {
                continue;
            };
            if number < 2 || number - 2 >= scalars.len() {
                continue;
            }
            let scalar = scalars[number - 2];
            let what = format!("U+{:04X} after {ctx:?}: row {row:?}", u32::from(scalar));
            assert_eq!(row[divider], "│", "the divider moved: {what}");
            let close_left = (left..divider).find(|&x| row[x].ends_with(']'));
            let close_right = (right..row.len()).find(|&x| row[x].ends_with(']'));
            let (Some(at_left), Some(at_right)) = (close_left, close_right) else {
                panic!("a side lost its `]`: {what}");
            };
            assert_eq!(
                at_left - left,
                at_right - right,
                "the sides disagree: {what}"
            );
            checked += 1;
        }
        assert_eq!(checked, scalars.len(), "rows found");
        checked
    }

    /// Representatives of every class the lane's sweep found (U+FF9E and U+FF9F alone and after
    /// a halfwidth kana; lam with alef; a Lisu tone pair; Tifinagh with its joiner; a wide, a
    /// zero-width, a Prepend, an escaped and a plain scalar) and every 97th scalar value.
    #[test]
    fn a_sample_of_scalars_is_drawn_where_the_cockpit_counts_it() {
        let classes = [
            '\u{FF9E}', '\u{FF9F}', '\u{301}', '\u{1161}', '\u{600}', '\u{605}', '界', 'a',
            '\u{1b}', '\u{200b}', '\u{3000}', '\u{17D8}',
        ];
        let sample: Vec<char> = (0u32..=0x0010_FFFF)
            .step_by(97)
            .filter_map(char::from_u32)
            .chain(classes)
            .filter(|&c| c != '\n' && c != '\r' && c != ']')
            .collect();
        let mut rows = 0;
        for chunk in sample.chunks(4000) {
            rows += sides_agree(chunk, "");
            rows += sides_agree(chunk, "a");
        }
        // The context-sensitive widths of unicode-width's string function, after a letter.
        for ctx in ["\u{FF76}", "\u{644}", "\u{A4F9}", "\u{2D4F}\u{2D7F}"] {
            rows += sides_agree(&['\u{FF9E}', '\u{627}', '\u{A4FC}', '\u{2D3E}', 'x'], ctx);
        }
        assert!(rows > 2 * 11_000, "{rows}");
    }

    /// The full sweep (lane TUI-W, register KI-300): every scalar value but `\n`, `\r` and `]`,
    /// alone and after a letter. Run in release when a version in [`MEASURED_ON`] moves:
    /// `cargo test --release -p deep-diff-forge-tui -- --ignored every_scalar`.
    #[test]
    #[ignore = "the full sweep: about a minute in release; run it when a library version moves"]
    fn every_scalar_is_drawn_where_the_cockpit_counts_it() {
        let all: Vec<char> = (0u32..=0x0010_FFFF)
            .filter_map(char::from_u32)
            .filter(|&c| c != '\n' && c != '\r' && c != ']')
            .collect();
        let mut rows = 0;
        for chunk in all.chunks(8000) {
            rows += sides_agree(chunk, "");
            rows += sides_agree(chunk, "a");
        }
        assert_eq!(rows, 2 * all.len());
    }

    /// With wrap on, every character of a line is drawn in one of its rows: numbered markers
    /// between the measured classes all appear, in order, in the inline rows' cells (KI-300: a
    /// row's last cell by the old count was drawn in no row).
    #[test]
    fn with_wrap_on_no_character_falls_between_rows() {
        for unit in [
            "\u{FF76}\u{FF9E}",
            "\u{644}\u{627}",
            "\u{A4F9}\u{A4FC}",
            "界",
            "e\u{301}",
        ] {
            let line: String = (0..40_u8).fold(String::new(), |mut line, i| {
                line.push_str(unit);
                line.push(char::from(b'0' + i % 10));
                line
            });
            for cols in [40_u16, 41, 44, 50, 61, 80, 100] {
                let patch = format!("--- a/x.txt\n+++ b/x.txt\n@@ -1 +1 @@\n-{line}\n+z\n");
                let mut app = ReviewApp::from_review(&parse(&patch).unwrap());
                app.handle(AppEvent::ToggleWrap);
                let mut terminal = Terminal::new(TestBackend::new(cols, 200)).unwrap();
                terminal.draw(|out| crate::ui::render(out, &app)).unwrap();
                let buf = terminal.backend().buffer();
                let rows: Vec<Vec<String>> = (0..200)
                    .map(|y| {
                        (0..cols)
                            .map(|x| buf[(x, y)].symbol().to_string())
                            .collect()
                    })
                    .collect();
                // From the frame: the hunk header gives the pane's inner columns, the removed
                // line's marker its text column; its rows run to the added line's marker.
                let header = rows
                    .iter()
                    .position(|r| r.concat().contains("@@ -1 +1 @@"))
                    .unwrap();
                let inner = rows[header].iter().position(|s| s == "@").unwrap();
                let edge = rows[header].iter().rposition(|s| s == "│").unwrap();
                let first = header + rows[header..].iter().position(|r| r[inner] == "▌").unwrap();
                let marker = (inner + 1..edge).find(|&x| rows[first][x] == "-").unwrap();
                let mut digits = String::new();
                for row in &rows[first..] {
                    if row[marker] == "+" {
                        break;
                    }
                    digits.extend(
                        row[marker + 2..edge]
                            .concat()
                            .chars()
                            .filter(char::is_ascii_digit),
                    );
                }
                let want: String = (0..40_u8).map(|i| char::from(b'0' + i % 10)).collect();
                assert!(
                    digits.contains(&want),
                    "{unit:?} at {cols} columns: {digits}"
                );
            }
        }
    }

    /// Lane TUI-W row 2 in the frame: a mark after a highlighted number token is drawn in the
    /// number's cell, inline and side by side, wrap off and on (before, the renderer met it first
    /// in the next span and drew it in no cell).
    #[test]
    fn a_mark_after_a_highlighted_token_is_drawn() {
        let patch = "--- a/x.rs\n+++ b/x.rs\n@@ -1 +1 @@\n-let x = 1\u{301};\n+let x = 1\u{300};\n";
        for side in [false, true] {
            for wrap in [false, true] {
                let mut app = ReviewApp::from_review(&parse(patch).unwrap());
                if side {
                    app.handle(AppEvent::ToggleLayout);
                }
                if wrap {
                    app.handle(AppEvent::ToggleWrap);
                }
                let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
                terminal.draw(|out| crate::ui::render(out, &app)).unwrap();
                let buf = terminal.backend().buffer();
                let symbols: Vec<&str> = buf
                    .content()
                    .iter()
                    .map(ratatui::buffer::Cell::symbol)
                    .collect();
                for mark in ["1\u{301}", "1\u{300}"] {
                    assert!(
                        symbols.contains(&mark),
                        "side {side}, wrap {wrap}: {mark:?}"
                    );
                }
            }
        }
    }
}
