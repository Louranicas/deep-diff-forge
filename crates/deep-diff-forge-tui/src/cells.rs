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
    /// The rows so far ended inside a code-point token (lane TUI-W fix round, row 8): the next
    /// row opens it again, so a token wrapped over three or more rows keeps its style on each.
    inside: bool,
}

impl<'a> DrawnChunks<'a> {
    pub(crate) fn new(text: &'a str, width: usize) -> Self {
        Self {
            graphemes: text.graphemes(true),
            width: width.max(1),
            pending: None,
            given: 0,
            done: false,
            inside: false,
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
        // A row that begins inside a token opens it again: the mark paints no cell.
        let mut row = String::new();
        if self.inside {
            row.push(TOKEN_OPEN);
        }
        let mut filled = false;
        let mut used = 0;
        loop {
            let Some(grapheme) = self.pending.take().or_else(|| self.graphemes.next()) else {
                self.done = true;
                // The last row, or the one empty row of an empty text.
                return (filled || self.given == 0).then(|| {
                    self.given += 1;
                    row
                });
            };
            let cells = grapheme_cells(grapheme);
            if used + cells > self.width && filled {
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
            filled = true;
            match grapheme.chars().next() {
                Some(TOKEN_OPEN) => self.inside = true,
                Some(TOKEN_CLOSE) => self.inside = false,
                _ => {}
            }
        }
    }
}

/// How many rows [`drawn_wrap`] gives, counted without building them; text of ASCII alone (after
/// `display_safe`, one cell a byte, a tab four) without segmenting it.
#[must_use]
pub(crate) fn drawn_row_count(text: &str, width: usize) -> usize {
    if text.is_ascii() {
        // A byte is a cell, a tab four, a control character (a token's mark) none.
        let cells: usize = text
            .bytes()
            .map(|b| match b {
                b'\t' => 4,
                b if b.is_ascii_control() => 0,
                _ => 1,
            })
            .sum();
        return cells.div_ceil(width.max(1)).max(1);
    }
    DrawnChunks::new(&expand_tabs(text), width).count()
}

/// Opens a token in a row's text: a character the renderer would paint in no cell, shown by the
/// cockpit as its code point (lane TUI-W row 6; Vesper's answer 4). `display_safe` leaves no
/// control character but the tab in a line, so these two cannot come from the source; the
/// renderer paints neither, and [`crate::paint::row_spans`] takes them out and gives the text
/// between them the token style.
pub(crate) const TOKEN_OPEN: char = '\u{1}';
/// Closes a token (see [`TOKEN_OPEN`]).
pub(crate) const TOKEN_CLOSE: char = '\u{2}';

/// The `Prepend` code points of unicode-segmentation 1.13.3: each is joined to the character
/// after it, in one cell (lane TUI-W step 1's sweep: 27 code points; held by a member against
/// the library).
const PREPEND: [(char, char); 15] = [
    ('\u{600}', '\u{605}'),
    ('\u{6DD}', '\u{6DD}'),
    ('\u{70F}', '\u{70F}'),
    ('\u{890}', '\u{891}'),
    ('\u{8E2}', '\u{8E2}'),
    ('\u{D4E}', '\u{D4E}'),
    ('\u{110BD}', '\u{110BD}'),
    ('\u{110CD}', '\u{110CD}'),
    ('\u{111C2}', '\u{111C3}'),
    ('\u{113D1}', '\u{113D1}'),
    ('\u{1193F}', '\u{1193F}'),
    ('\u{11941}', '\u{11941}'),
    ('\u{11A84}', '\u{11A89}'),
    ('\u{11D46}', '\u{11D46}'),
    ('\u{11F02}', '\u{11F02}'),
];

fn is_prepend(c: char) -> bool {
    PREPEND.iter().any(|&(lo, hi)| (lo..=hi).contains(&c))
}

/// Whether `safe` holds a character the renderer would paint in no cell or join to the next.
fn needs_tokens(safe: &str) -> bool {
    !safe.is_ascii()
        && safe.graphemes(true).any(|g| {
            !g.contains(char::is_control)
                && (grapheme_cells(g) == 0
                    || g.chars().next().is_some_and(is_prepend) && g.chars().count() > 1)
        })
}

fn push_token(out: &mut String, c: char) {
    use std::fmt::Write as _;
    out.push(TOKEN_OPEN);
    let _ = write!(out, "\\u{{{:04x}}}", u32::from(c));
    out.push(TOKEN_CLOSE);
}

/// A line's text as the cockpit shows it (lane TUI-W row 6; Vesper's answer 4): `display_safe`'s,
/// with every grapheme the renderer would paint in no cell (a combining mark with no base before
/// it, a Hangul vowel or final with no initial, a scalar of zero width that is a grapheme of its
/// own) and every `Prepend` code point at a grapheme's start (joined to the next character's
/// cell) written as its code point, `\u{0301}`, between [`TOKEN_OPEN`] and [`TOKEN_CLOSE`].
/// A mark on a base that paints is left as it is. Width, cutting, wrapping, the rows and the
/// drawn comparison all read this text.
pub(crate) fn row_text(raw: &str) -> std::borrow::Cow<'_, str> {
    #[cfg(test)]
    ROW_TEXT_CALLS.with(|calls| calls.set(calls.get() + 1));
    let safe = deep_diff_forge_core::display_safe(raw);
    if !needs_tokens(&safe) {
        return safe;
    }
    let mut out = String::with_capacity(safe.len() + 16);
    for grapheme in safe.graphemes(true) {
        row_pieces(grapheme, |piece| {
            out.push_str(piece);
            true
        });
    }
    std::borrow::Cow::Owned(out)
}

/// The start of [`row_text`]`(raw)` that a row cut to `cells` reads (lane TUI-W fix round, row 2):
/// its pieces until their cells pass `cells` by more than two, and one piece more (a piece is a
/// whole grapheme or one token, and a token begins with a control mark, so no later piece joins
/// the last one given); the whole row text when it is
/// shorter. `drawn_clip` to `cells` and `drawn_width_past` past `cells` read the same in it as in
/// the whole row text (held by its member), and one line of 15 million lone marks no longer
/// builds 150 MB of tokens for the few dozen cells a row shows.
pub(crate) fn row_text_head(raw: &str, cells: usize) -> std::borrow::Cow<'_, str> {
    let safe = deep_diff_forge_core::display_safe(raw);
    if !needs_tokens(&safe) {
        return safe;
    }
    let mut out = String::new();
    let mut used = 0_usize;
    let mut past = false;
    for grapheme in safe.graphemes(true) {
        let whole = row_pieces(grapheme, |piece| {
            out.push_str(piece);
            if past {
                return false;
            }
            used += drawn_width(&expand_tabs(piece));
            past = used > cells.saturating_add(2);
            true
        });
        if !whole {
            break;
        }
    }
    std::borrow::Cow::Owned(out)
}

// How many times `row_text` ran on this thread (lane TUI-W fix round, row 1: the budget's
// admission builds no row text; its member counts the calls).
#[cfg(test)]
thread_local! {
    pub(crate) static ROW_TEXT_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The pieces [`row_text`] writes for one grapheme of display-safe text, in order: the grapheme,
/// or its characters as tokens, or its leading `Prepend` characters as tokens and the rest. `push`
/// says whether to go on; it returns whether every piece was given.
fn row_pieces(grapheme: &str, mut push: impl FnMut(&str) -> bool) -> bool {
    let mut token = String::new();
    let mut push_one = |c: char, push: &mut dyn FnMut(&str) -> bool| {
        token.clear();
        push_token(&mut token, c);
        push(&token)
    };
    if grapheme.contains(char::is_control) {
        return push(grapheme);
    }
    if grapheme_cells(grapheme) == 0 {
        return grapheme.chars().all(|c| push_one(c, &mut push));
    }
    let mut rest = grapheme;
    while let Some(c) = rest.chars().next().filter(|&c| is_prepend(c)) {
        if rest.len() == c.len_utf8() {
            break;
        }
        if !push_one(c, &mut push) {
            return false;
        }
        rest = &rest[c.len_utf8()..];
    }
    push(rest)
}

/// The bytes one source character becomes after `display_safe` and tab expansion, the text the
/// base's and the CJK reading read (lane TUI-W fix round, row 1; Vesper's report, M1): a tab four
/// spaces, another control character its `\xNN` escape, a bidi, invisible or separator character
/// its `\u{…}` escape, every other character itself. Held against `display_safe` and `expand_tabs`
/// on every scalar value by its member.
pub(crate) fn displayed_len(c: char) -> usize {
    if c.is_control() {
        // A tab's four spaces, or `\xNN` (every control character is at most U+009F).
        4
    } else if deep_diff_forge_core::is_unsafe_in_untrusted_text(c) {
        // `\u{`, at least four hexadecimal digits, `}`.
        4 + format!("{:x}", u32::from(c)).len().max(4)
    } else {
        c.len_utf8()
    }
}

/// How many rows [`DrawnChunks`] makes of `expand_tabs(row_text(raw))` at `width`, where `safe`
/// is `display_safe(raw)`, counted as they stream and without building the row text: exact up to
/// `most`; past it, `most + 1`, and the count stops there (lane TUI-W fix round, row 1). The
/// pieces of each grapheme are joined into a window that keeps only the last grapheme open, so a
/// piece that joins the grapheme before it (a space of an expanded tab and a spacing mark) is
/// segmented as the whole text segments it. Held against [`drawn_row_count`] by its member.
pub(crate) fn drawn_rows_at_most(safe: &str, width: usize, most: usize) -> usize {
    let width = width.max(1);
    if safe.is_ascii() {
        let cells = safe
            .bytes()
            .map(|b| match b {
                b'\t' => 4,
                b if b.is_ascii_control() => 0,
                _ => 1,
            })
            .fold(0_usize, usize::saturating_add);
        return cells.div_ceil(width).max(1).min(most.saturating_add(1));
    }
    let mut wrap = RowWrap {
        width,
        used: 0,
        open: false,
        rows: 0,
    };
    let mut window = String::new();
    for grapheme in safe.graphemes(true) {
        row_pieces(grapheme, |piece| {
            window.push_str(&expand_tabs(piece));
            true
        });
        let mut graphemes = window.grapheme_indices(true).peekable();
        let mut keep = 0;
        while let Some((at, g)) = graphemes.next() {
            if graphemes.peek().is_none() {
                keep = at;
                break;
            }
            wrap.take(g);
        }
        window.drain(..keep);
        if wrap.rows > most {
            return most.saturating_add(1);
        }
    }
    let window_graphemes: Vec<&str> = window.graphemes(true).collect();
    for g in window_graphemes {
        wrap.take(g);
    }
    (wrap.rows + usize::from(wrap.open || wrap.rows == 0)).min(most.saturating_add(1))
}

/// [`DrawnChunks`]'s wrap, counting rows instead of making them.
struct RowWrap {
    width: usize,
    used: usize,
    /// The current row holds something (a zero-cell grapheme too).
    open: bool,
    /// Rows finished.
    rows: usize,
}

impl RowWrap {
    fn take(&mut self, grapheme: &str) {
        let cells = grapheme_cells(grapheme);
        if self.used + cells > self.width && self.open {
            self.rows += 1;
            self.used = 0;
        }
        self.used += if cells > self.width { 1 } else { cells };
        self.open = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{AppEvent, ReviewApp};
    use deep_diff_forge_patch::parse;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::Modifier;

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

    /// The `Prepend` list is the library's: a scalar before `X` makes one grapheme with it
    /// exactly when it is in the list (every scalar value; a version move fails here).
    /// Lane TUI-W fix round, row 2: a row cut to its cells reads the same in the start of the row
    /// text as in the whole of it (the cut, and whether the text fills the cells), on every text
    /// of up to three units over the row-count member's alphabet and a few long ones, at 0 to 12
    /// cells; and the start is short: 80 cells of a million lone marks take under a kilobyte.
    #[test]
    fn the_start_of_the_row_text_cuts_as_the_whole_does() {
        let units = [
            "a",
            "\t",
            "\u{903}",
            "\u{600}",
            "\u{301}",
            "界",
            "\u{FF9E}",
            "\u{1F1E6}",
            "\u{1F3FB}",
            "\u{200d}",
            "\u{1100}",
            "\u{1161}",
            "e\u{301}",
            "\u{7}",
            "\u{202e}",
            "\u{AC00}",
        ];
        let mut texts = vec![String::new()];
        for a in units {
            for b in units {
                for c in units {
                    texts.push(format!("{a}{b}{c}"));
                }
            }
        }
        for unit in units {
            texts.push(unit.repeat(20));
            texts.push(format!("{}{unit}", "\u{301}".repeat(9)));
        }
        for raw in &texts {
            let whole = expand_tabs(&row_text(raw)).into_owned();
            for cells in 0..=12 {
                let head = expand_tabs(&row_text_head(raw, cells)).into_owned();
                assert!(whole.starts_with(&head), "{raw:?}");
                assert_eq!(
                    drawn_clip(&head, cells),
                    drawn_clip(&whole, cells),
                    "{raw:?} {cells}"
                );
                let w = cells.max(1);
                assert_eq!(
                    drawn_width_past(&head, w) >= w,
                    drawn_width_past(&whole, w) >= w,
                    "{raw:?} {cells}"
                );
            }
        }
        let marks = "\u{301}".repeat(1_000_000);
        assert!(row_text_head(&marks, 80).len() < 1024);
    }

    /// Lane TUI-W fix round, row 1: the bytes the admission charges for a character are the bytes
    /// `display_safe` and `expand_tabs` make of it, on every scalar value.
    #[test]
    fn displayed_len_is_what_display_safe_and_tab_expansion_make() {
        let mut checked = 0;
        for c in (0..=0x10_FFFF_u32).filter_map(char::from_u32) {
            let made = expand_tabs(&deep_diff_forge_core::display_safe(
                c.encode_utf8(&mut [0; 4]),
            ))
            .len();
            assert_eq!(displayed_len(c), made, "{c:?}");
            checked += 1;
        }
        assert_eq!(checked, 0x11_0000 - 0x800);
    }

    /// Lane TUI-W fix round, row 1: the admission's streamed row count is the row count of the row
    /// text it does not build, and past its limit it says one more than the limit: every text of
    /// up to three units over an alphabet with the joins a piece can make (a tab's space before a
    /// spacing mark, a Prepend before a tab, tokens, wide, U+FF9E, regional indicators), widths 1
    /// to 12.
    #[test]
    fn the_streamed_row_count_is_the_row_texts() {
        let units = [
            "a",
            "\t",
            "\u{903}",
            "\u{600}",
            "\u{301}",
            "界",
            "\u{FF9E}",
            "\u{1F1E6}",
            "\u{1F3FB}",
            "\u{200d}",
            "\u{1100}",
            "\u{1161}",
            "e\u{301}",
            "\u{7}",
            "\u{202e}",
            "\u{AC00}",
        ];
        let mut texts = vec![String::new()];
        for a in units {
            for b in units {
                for c in units {
                    texts.push(format!("{a}{b}{c}"));
                }
            }
        }
        texts.push("x".repeat(30));
        texts.push(format!("{}\u{903}", "\t".repeat(7)));
        for raw in &texts {
            let safe = deep_diff_forge_core::display_safe(raw);
            for width in 1..=12 {
                let rows = drawn_row_count(&row_text(raw), width);
                assert_eq!(
                    drawn_rows_at_most(&safe, width, usize::MAX - 1),
                    rows,
                    "{raw:?} at {width}"
                );
                for most in 0..rows {
                    assert_eq!(drawn_rows_at_most(&safe, width, most), most + 1, "{raw:?}");
                }
            }
        }
    }

    #[test]
    fn the_prepend_list_is_the_librarys() {
        let mut found = Vec::new();
        for c in (0u32..=0x0010_FFFF).filter_map(char::from_u32) {
            if c.is_control() {
                continue;
            }
            let text = format!("{c}X");
            let joined = text.graphemes(true).count() == 1;
            assert_eq!(joined, is_prepend(c), "U+{:04X}", u32::from(c));
            if joined {
                found.push(c);
            }
        }
        assert_eq!(found.len(), 27, "{found:?}");
    }

    /// The cells of a one-pair patch's frame, with each cell's modifiers.
    fn cells_of(old: &str, new: &str, file: &str, side: bool) -> Vec<(String, Modifier)> {
        let patch = format!("--- a/{file}\n+++ b/{file}\n@@ -1 +1 @@\n-{old}\n+{new}\n");
        let mut app = ReviewApp::from_review(&parse(&patch).unwrap());
        if side {
            app.handle(AppEvent::ToggleLayout);
        }
        let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
        terminal.draw(|out| crate::ui::render(out, &app)).unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| (c.symbol().to_string(), c.modifier))
            .collect()
    }

    /// Whether the frame shows `token` in token-style cells (reversed), in a row of its own.
    fn shows_token(cells: &[(String, Modifier)], token: &str) -> bool {
        let text: String = cells.iter().map(|(s, _)| s.as_str()).collect();
        let reversed: String = cells
            .iter()
            .map(|(s, m)| {
                if m.contains(Modifier::REVERSED) {
                    s.as_str()
                } else {
                    "~"
                }
            })
            .collect();
        text.contains(token) && reversed.contains(token)
    }

    /// Lane TUI-W row 6 (Vesper's answer 4): a character the renderer would paint in no cell is
    /// drawn as its code point in the cockpit's token style: a mark at a row's start, a Hangul
    /// vowel after a letter (the 269 class), each of the 27 Prepend code points, in both layouts;
    /// a mark on a base is left as it is; the literal source spelling `\u{0301}` is not drawn in
    /// the token style.
    #[test]
    fn characters_painted_in_no_cell_are_shown_as_tokens() {
        for side in [false, true] {
            let cells = cells_of("X", "\u{301}X", "x.txt", side);
            assert!(
                shows_token(&cells, "\\u{0301}"),
                "side {side}: leading mark"
            );
            let cells = cells_of("aX", "a\u{1161}X", "x.txt", side);
            assert!(
                shows_token(&cells, "\\u{1161}"),
                "side {side}: Hangul vowel"
            );
            let cells = cells_of("ab", "e\u{301}b", "x.rs", side);
            assert!(
                !cells.iter().any(|(_, m)| m.contains(Modifier::REVERSED)),
                "side {side}: an attached mark is shown as it is"
            );
            // The literal spelling in the source: same text, no token style.
            let cells = cells_of("ab", "\\u{0301}b", "x.txt", side);
            let text: String = cells.iter().map(|(s, _)| s.as_str()).collect();
            assert!(
                text.contains("\\u{0301}b") && !shows_token(&cells, "\\u{0301}"),
                "side {side}: the literal spelling"
            );
        }
        for (lo, hi) in PREPEND {
            for c in (u32::from(lo)..=u32::from(hi)).filter_map(char::from_u32) {
                let token = format!("\\u{{{:04x}}}", u32::from(c));
                for side in [false, true] {
                    let cells = cells_of("X", &format!("{c}X"), "x.txt", side);
                    assert!(
                        shows_token(&cells, &token),
                        "U+{:04X}, side {side}",
                        u32::from(c)
                    );
                }
            }
        }
    }

    /// Lane TUI-W fix round, row 8 (the Claude reviewer's L1): a token wrapped over three or more
    /// rows keeps its style on every row. (1) For a line of two lone U+0301 and `abc` wrapped at 1
    /// to 12 cells, every character of every row's spans is in the token style exactly where it is
    /// part of a token. (2) His frame: side by side, wrap on, 60 columns, a nine-digit gutter
    /// (a hunk at line 100,000,000): the middle row `{0301` is drawn reversed.
    #[test]
    fn a_token_wrapped_over_three_rows_keeps_its_style() {
        let palette = crate::theme::ThemeKind::Dark.palette();
        let base = ratatui::style::Style::default();
        let raw = "\u{301}\u{301}abc";
        let text = row_text(raw);
        // Each shown character and whether it is part of a token.
        let mut expected = Vec::new();
        let mut inside = false;
        for c in text.chars() {
            match c {
                TOKEN_OPEN => inside = true,
                TOKEN_CLOSE => inside = false,
                c => expected.push((c, inside)),
            }
        }
        for width in 1..=12 {
            let mut got = Vec::new();
            for row in DrawnChunks::new(&text, width) {
                for span in crate::paint::row_spans(
                    deep_diff_forge_syntax::Language::Unsupported,
                    &row,
                    false,
                    &palette,
                    base,
                ) {
                    let token = span.style == crate::paint::token_style(&palette);
                    got.extend(span.content.chars().map(|c| (c, token)));
                }
            }
            assert_eq!(got, expected, "at {width}");
        }
        let patch = "--- a/x.txt\n+++ b/x.txt\n@@ -100000000,3 +100000000,3 @@\n ctx\n-\u{301}\u{301}abc\n+\u{600}abc\n ctx2\n";
        let mut app = ReviewApp::from_review(&parse(patch).unwrap());
        app.handle(AppEvent::ToggleLayout);
        app.handle(AppEvent::ToggleWrap);
        let mut terminal = Terminal::new(TestBackend::new(60, 30)).unwrap();
        terminal.draw(|out| crate::ui::render(out, &app)).unwrap();
        let buf = terminal.backend().buffer();
        let mut middle = 0;
        for y in 0..30 {
            let row: Vec<&ratatui::buffer::Cell> = (0..60).map(|x| &buf[(x, y)]).collect();
            let text: String = row.iter().map(|c| c.symbol()).collect();
            if let Some(at) = text.find("{0301") {
                let start = text[..at].chars().count();
                assert!(
                    row[start..start + 5]
                        .iter()
                        .all(|c| c.modifier.contains(Modifier::REVERSED)),
                    "row {y}: {text}"
                );
                middle += 1;
            }
        }
        assert!(middle >= 1, "no row holds the token's middle");
    }

    /// Lane TUI-W fix round, row 9 (L3; Vesper's answer 1, §4): marks and tokens after a
    /// highlighted token and at a span boundary, in a highlighted language (`x.rs`), both layouts:
    /// a mark after a number that ends a highlight span is drawn in its base's cell; a mark after a
    /// string literal's closing quote too; a Prepend joined to the character after a keyword is
    /// shown as its token.
    #[test]
    fn tokens_and_marks_after_a_highlight_boundary() {
        for side in [false, true] {
            for (old, new, with_base) in [
                ("let x = 1;", "let x = 1\u{301};", "1\u{301}"),
                ("let s = \"a\";", "let s = \"a\"\u{301};", "\"\u{301}"),
            ] {
                let cells = cells_of(old, new, "x.rs", side);
                assert!(
                    cells.iter().any(|(s, _)| s == with_base),
                    "side {side}: {new:?}"
                );
                assert!(
                    !cells.iter().any(|(_, m)| m.contains(Modifier::REVERSED)),
                    "side {side}: {new:?}"
                );
            }
            let cells = cells_of("fn x() {}", "fn \u{600}x() {}", "x.rs", side);
            assert!(
                shows_token(&cells, "\\u{0600}"),
                "side {side}: after a keyword"
            );
        }
    }

    /// The token marks never reach a cell and count no width.
    #[test]
    fn token_marks_are_no_cells() {
        let text = row_text("\u{301}X");
        assert!(text.contains(TOKEN_OPEN) && text.contains(TOKEN_CLOSE));
        assert_eq!(drawn_width(&text), "\\u{0301}X".len());
        assert_eq!(drawn_row_count(&text, 3), "\\u{0301}X".len().div_ceil(3));
        assert_eq!(drawn_wrap(&text, 100).len(), 1);
    }
}
