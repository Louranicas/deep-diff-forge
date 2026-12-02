// DDF integration: R31, R32. Measure displayed cells and preserve grapheme boundaries after terminal-safety escaping; keep remaining chrome/wrap geometry visible as work.
// Design/status: docs/RECOMMENDATION_INTEGRATION.md#terminal-geometry
// Module index: docs/RECOMMENDATION_INTEGRATION.md#terminal-geometry
//! Diff rendering for both layouts, as one scrollable line list.
//!
//! The review is one continuous, scrollable document — every file stacked with a
//! section header, its anchored notes (as full-width rounded boxes that span both
//! columns), and each hunk's `@@` header and rows. [`diff_window`] builds only the
//! rows inside the viewport: it walks the document once to count rows and find each
//! file's section, then builds and paints only the visible window. Building and
//! painting every row on every frame cost 7.2 s per key at 900,000 lines, and passing
//! the offset through ratatui's `u16` paragraph scroll hid every row past 65,535
//! (bug hunt 2026-11-01). Inline shows a unified column; side-by-side composes
//! `old │ new` rows with a coloured change-bar gutter. Both fold long unchanged
//! runs to a `··· N unchanged lines ···` marker. Rows are syntax-coloured via
//! [`crate::paint`] (terminal-safe), tinted by change kind.

use crate::paint::{needs_escaping, row_spans, safe_span};
use crate::state::{LayoutMode, ReviewApp};
use crate::theme::Palette;
use deep_diff_forge_agent::{AnnotationSource, anchor_path, grounding_of, source_of};
use deep_diff_forge_core::{
    AgentAnnotation, PatchHunk, PatchLine, PatchLineKind, ReviewFile, display_safe,
};
use deep_diff_forge_graph::change_counts;
use deep_diff_forge_projection::{
    LOSSY, NO_NEWLINE, RENDERS_ALIKE, cell_width, clip_cells, expand_tabs, fit_cells, gutter_width,
    line_notes, renders_alike, wrap_cells,
};
use deep_diff_forge_syntax::{Language, detect_language};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;

/// Context runs strictly longer than this collapse to one fold marker.
const FOLD_CONTEXT: usize = 6;

/// The rows of the review document inside a viewport, and where they sit in it.
pub(crate) struct DocumentWindow {
    /// The visible rows: at most the viewport's height.
    pub(crate) lines: Vec<Line<'static>>,
    /// Rows in the whole document.
    pub(crate) total: usize,
    /// The document row shown first (`lines[0]`).
    pub(crate) offset: usize,
}

/// The document rows from the selected file's section start plus `delta`, at most `height`
/// of them. The offset is clamped to the last row, so over-scrolling shows the document's end.
#[must_use]
pub(crate) fn diff_window(
    app: &ReviewApp,
    palette: &Palette,
    width: usize,
    delta: usize,
    height: usize,
) -> DocumentWindow {
    let mut count = Rows::new(0..0, false);
    let sections = document(&mut count, app, palette, width, None);
    let total = count.next;
    let base = sections
        .get(app.selected_index())
        .map_or(0, |section| section.start);
    let offset = base.saturating_add(delta).min(total.saturating_sub(1));
    let mut rows = Rows::new(offset..offset.saturating_add(height), true);
    document(&mut rows, app, palette, width, Some(&sections));
    DocumentWindow {
        lines: rows.lines,
        total,
        offset,
    }
}

/// Render the whole review as one document — every file stacked in ranked order — and return
/// the start line of each file's section. The selected file's header is emphasised; all other
/// files render the same way, so paging flows from one file straight into the next.
#[cfg(test)]
#[must_use]
pub(crate) fn diff_document(
    app: &ReviewApp,
    palette: &Palette,
    width: usize,
) -> (Vec<Line<'static>>, Vec<usize>) {
    let mut rows = Rows::new(0..usize::MAX, false);
    let sections = document(&mut rows, app, palette, width, None);
    (rows.lines, sections.iter().map(|s| s.start).collect())
}

/// A sink for document rows: every row is counted, and only a row inside `window` is built.
/// With `stop` set, the walk ends once the window is full.
struct Rows {
    next: usize,
    window: Range<usize>,
    stop: bool,
    lines: Vec<Line<'static>>,
}

impl Rows {
    fn new(window: Range<usize>, stop: bool) -> Self {
        Self {
            next: 0,
            window,
            stop,
            lines: Vec::new(),
        }
    }

    fn push(&mut self, make: impl FnOnce() -> Line<'static>) {
        if self.window.contains(&self.next) {
            self.lines.push(make());
        }
        self.next += 1;
    }

    /// Whether any of the next `n` rows falls inside the window.
    fn wants(&self, n: usize) -> bool {
        self.next < self.window.end && self.next + n > self.window.start
    }

    fn extend(&mut self, lines: Vec<Line<'static>>) {
        for line in lines {
            self.push(|| line);
        }
    }

    /// Whether the walk can end: the window is full and the rows after it are not needed.
    fn done(&self) -> bool {
        self.stop && self.next >= self.window.end
    }
}

/// Walk the document into `rows` and return each file's section (rows from its header to its
/// last row). With `known` (the sections of an earlier walk at the same width and options), a
/// section that ends before the window is skipped without being walked.
fn document(
    rows: &mut Rows,
    app: &ReviewApp,
    palette: &Palette,
    width: usize,
    known: Option<&[Range<usize>]>,
) -> Vec<Range<usize>> {
    if app.is_empty() {
        rows.push(|| dim_line("no files in review", palette));
        return Vec::new();
    }
    let side = app.layout() == LayoutMode::SideBySide;
    let mut sections = Vec::with_capacity(app.file_count());
    for (i, file) in app.content().iter().enumerate() {
        if rows.done() {
            break;
        }
        if i > 0 {
            rows.push(Line::default);
        }
        let start = rows.next;
        if let Some(section) = known.and_then(|known| known.get(i))
            && section.end <= rows.window.start
        {
            rows.next = section.end;
        } else {
            file_section(
                rows,
                app,
                file,
                i == app.selected_index(),
                palette,
                side,
                width,
            );
        }
        sections.push(start..rows.next);
    }
    sections
}

fn file_section(
    rows: &mut Rows,
    app: &ReviewApp,
    file: &ReviewFile,
    selected: bool,
    palette: &Palette,
    side: bool,
    width: usize,
) {
    let lang = detect_language(&file.path);
    // One number width per file, from its largest line number, for drawing, clipping, wrapping
    // and the look-alike judgement alike (lane TUI round 2, row 4: a fixed width let line 123457
    // push the differing cell off screen with no note).
    let gutter = gutter_width(file);
    rows.push(|| section_header(file, selected, palette));
    rows.push(|| rule(palette, width));

    if app.show_notes() {
        for note in app.file_notes(&file.path) {
            rows.extend(note_box(note, palette, width));
        }
    }
    if file.patch_twin.hunks.is_empty() {
        rows.push(|| dim_line("(no textual diff)", palette));
        return;
    }
    for hunk in &file.patch_twin.hunks {
        if rows.done() {
            return;
        }
        if app.show_notes() {
            for note in app.hunk_notes(&file.path, hunk.id) {
                rows.extend(note_box(note, palette, width));
            }
        }
        for line in hunk_header(hunk, palette, width) {
            rows.push(|| line);
        }
        push_rows(
            rows,
            hunk,
            lang,
            palette,
            RowOptions {
                fold: app.fold(),
                side,
                width,
                wrap_lines: app.wrap_lines(),
                gutter,
            },
        );
    }
}

// ===== row emission with context folding =====

#[derive(Clone, Copy)]
struct RowOptions {
    fold: bool,
    side: bool,
    width: usize,
    wrap_lines: bool,
    /// The file's line-number width (`projection::gutter_width`: its largest number's digits,
    /// at least four).
    gutter: usize,
}

impl RowOptions {
    /// The width of each of an inline row's two number fields: the file's, at least five.
    fn inline_num(self) -> usize {
        self.gutter.max(5)
    }

    /// One side-by-side column.
    fn col(self) -> Col {
        Col {
            cells: self.width.saturating_sub(3) / 2,
            num: self.gutter,
        }
    }
}

/// One side-by-side column: its cells and the width of its number field.
#[derive(Clone, Copy)]
struct Col {
    cells: usize,
    num: usize,
}

/// Whether a line carries a per-line note of its own (lossy, or no final newline).
fn flagged(line: &PatchLine) -> bool {
    line.lossy || line.no_newline
}

fn push_rows(
    rows: &mut Rows,
    hunk: &PatchHunk,
    lang: Language,
    palette: &Palette,
    options: RowOptions,
) {
    if options.side {
        push_side(rows, hunk, lang, palette, options);
    } else {
        push_inline(rows, hunk, lang, palette, options);
    }
}

/// Inline (unified): one row per patch line; `-` and `+` are separate rows. Each row is followed
/// by the `\` notes `--layout inline` prints after it ([`inline_notes`]).
fn push_inline(
    rows: &mut Rows,
    hunk: &PatchHunk,
    lang: Language,
    palette: &Palette,
    options: RowOptions,
) {
    let partner = partners(&hunk.lines);
    let mut ctx: Vec<&PatchLine> = Vec::new();
    for (line, pair) in hunk.lines.iter().zip(partner) {
        if rows.done() {
            return;
        }
        if line.kind == PatchLineKind::Context {
            ctx.push(line);
            continue;
        }
        flush_inline_ctx(rows, &mut ctx, lang, palette, options);
        inline_rows(rows, line, lang, palette, options);
        let pair = pair.map(|r| &hunk.lines[r]);
        inline_notes(rows, line, pair, lang, palette, options);
    }
    flush_inline_ctx(rows, &mut ctx, lang, palette, options);
}

/// For each line of a hunk, the removed line it pairs with: the k-th added line of a change
/// block pairs with the k-th removed line, as [`pair_hunk`] zips them for side by side and as
/// `--layout inline` pairs them for its look-alike note.
fn partners(lines: &[PatchLine]) -> Vec<Option<usize>> {
    let mut paired = vec![None; lines.len()];
    let mut i = 0;
    while i < lines.len() {
        if lines[i].kind == PatchLineKind::Context {
            i += 1;
            continue;
        }
        let removed = i;
        while i < lines.len() && lines[i].kind == PatchLineKind::Removed {
            i += 1;
        }
        let removed = removed..i;
        let mut k = 0;
        while i < lines.len() && lines[i].kind == PatchLineKind::Added {
            if k < removed.len() {
                paired[i] = Some(removed.start + k);
            }
            k += 1;
            i += 1;
        }
    }
    paired
}

/// A look-alike judgement as kept: the pair's texts, its language and mode (the pane's width or
/// column, the number field's width, wrap, side by side) and the answer.
struct Judged {
    old: Box<str>,
    new: Box<str>,
    lang: Language,
    mode: (usize, usize, bool, bool),
    alike: bool,
}

/// The look-alike judgements made on this thread, by the hash of what they depend on, for one
/// palette (lane TUI, TUI-04d): drawing a pair costs microseconds, and the count walk of every
/// frame judges every pair of the document. A judgement depends only on the two texts, the
/// language (which splits the spans), the mode and the palette; the answer is a function of
/// them, so a kept answer is the answer, whichever app or frame asks. Kept outside the app,
/// which rendering only reads; emptied for another palette, and before it would keep more than
/// [`JUDGED_KEPT`] judgements or more than its budget of text ([`JUDGED_BYTES`]; a pair whose two
/// texts alone exceed the budget is judged each time and never kept).
struct JudgedMemo {
    palette: Option<Palette>,
    by_hash: HashMap<u64, Vec<Judged>>,
    count: usize,
    /// The bytes of text kept: both lines of every kept pair.
    bytes: usize,
    /// The most bytes of text it keeps.
    budget: usize,
}

impl Default for JudgedMemo {
    fn default() -> Self {
        Self {
            palette: None,
            by_hash: HashMap::new(),
            count: 0,
            bytes: 0,
            budget: JUDGED_BYTES,
        }
    }
}

/// At most this many judgements are kept on a thread.
const JUDGED_KEPT: usize = 1 << 17;

/// At most this many bytes of text are kept on a thread: the memo held a copy of both lines of
/// every pair per mode, by count alone, so megabyte lines judged at every width a resize passed
/// through kept gigabytes (lane TUI, TUI-04d memo row). 8 MiB keeps every judged pair of a 5.4 MB
/// diff (8,129 pairs, 1.1 MB of their text) in several modes at once.
const JUDGED_BYTES: usize = 8 << 20;

thread_local! {
    static JUDGED: RefCell<JudgedMemo> = RefCell::new(JudgedMemo::default());
}

/// The look-alike judgement of `(old, new)` in `mode`: the kept answer, or `judge`'s, kept.
fn judged_once(
    (old, new): (&PatchLine, &PatchLine),
    lang: Language,
    palette: &Palette,
    mode: (usize, usize, bool, bool),
    judge: impl FnOnce() -> bool,
) -> bool {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (
        old.text.as_str(),
        new.text.as_str(),
        std::mem::discriminant(&lang),
        mode,
    )
        .hash(&mut hasher);
    let hash = hasher.finish();
    let same =
        |j: &Judged| *j.old == *old.text && *j.new == *new.text && j.lang == lang && j.mode == mode;
    let kept = JUDGED.with_borrow_mut(|memo| {
        if memo.palette != Some(*palette) {
            *memo = JudgedMemo {
                palette: Some(*palette),
                budget: memo.budget,
                ..JudgedMemo::default()
            };
        }
        memo.by_hash
            .get(&hash)
            .and_then(|bucket| bucket.iter().find(|j| same(j)))
            .map(|j| j.alike)
    });
    if let Some(alike) = kept {
        return alike;
    }
    let alike = judge();
    let size = old.text.len() + new.text.len();
    JUDGED.with_borrow_mut(|memo| {
        if size > memo.budget {
            return;
        }
        if memo.count >= JUDGED_KEPT || memo.bytes + size > memo.budget {
            memo.by_hash.clear();
            memo.count = 0;
            memo.bytes = 0;
        }
        memo.count += 1;
        memo.bytes += size;
        memo.by_hash.entry(hash).or_default().push(Judged {
            old: old.text.as_str().into(),
            new: new.text.as_str().into(),
            lang,
            mode,
            alike,
        });
    });
    alike
}

/// This thread's memo emptied, keeping at most `budget` bytes of text from now on (tests).
#[cfg(test)]
fn judged_reset(budget: usize) {
    JUDGED.with_borrow_mut(|memo| {
        *memo = JudgedMemo {
            budget,
            ..JudgedMemo::default()
        };
    });
}

/// The judgements this thread's memo keeps and the bytes of text they hold (tests).
#[cfg(test)]
fn judged_kept() -> (usize, usize) {
    JUDGED.with_borrow(|memo| (memo.count, memo.bytes))
}

/// Draw `rows` as the diff pane draws its rows into `area`: one row each, unwrapped, left
/// aligned, cut at the area's edge (a grapheme that does not fit, or that takes no cell, is not
/// drawn). The pane ([`crate::ui`]) and the look-alike judgement both draw through this function
/// (lane TUI, TUI-04d), so the judgement reads the cells the pane writes.
pub(crate) fn draw_rows(rows: Vec<Line<'static>>, area: Rect, buf: &mut Buffer) {
    Paragraph::new(rows).render(area, buf);
}

/// The cells [`draw_rows`] writes for `rows`, `width` cells wide: of each row, for each of
/// `ranges`, the symbols of the cells in that range, joined, each column read once (a wide
/// grapheme stands for the cells it covers, as the probe's frame serializer reads them).
fn drawn_cells(
    rows: Vec<Line<'static>>,
    width: usize,
    ranges: &[Range<usize>],
) -> Vec<Vec<String>> {
    let w = u16::try_from(width).unwrap_or(u16::MAX);
    let h = u16::try_from(rows.len()).unwrap_or(u16::MAX);
    let area = Rect::new(0, 0, w, h);
    let mut buf = Buffer::empty(area);
    draw_rows(rows, area, &mut buf);
    ranges
        .iter()
        .map(|range| {
            (0..h)
                .map(|y| {
                    let mut row = String::new();
                    let mut x = range.start;
                    while let Some(at) = u16::try_from(x).ok().filter(|&at| x < range.end && at < w)
                    {
                        let symbol = buf[(at, y)].symbol();
                        row.push_str(symbol);
                        // The cells a wide grapheme covers are its own: each column is read
                        // once (lane TUI, TUI-04d row 1: a two-cell space separator was read
                        // as itself and the blank it covers, three blanks for two columns).
                        x += columns_of(symbol);
                    }
                    row
                })
                .collect()
        })
        .collect()
}

/// The columns a drawn grapheme takes: its cells, at least one (the cells after the first are
/// covered by it).
fn columns_of(symbol: &str) -> usize {
    cell_width(symbol).max(1)
}

/// Whether two sides' drawn text cells read the same, row for row: equal symbols, a row missing
/// on one side read as blanks, and, as `renders_alike` reads printed cells, space separators as
/// blanks and trailing blanks as nothing.
fn cells_alike(old: &[String], new: &[String]) -> bool {
    let blank = String::new();
    (0..old.len().max(new.len())).all(|k| {
        let (x, y) = (old.get(k).unwrap_or(&blank), new.get(k).unwrap_or(&blank));
        x == y || renders_alike(x, y, str::to_owned)
    })
}

/// Whether a removed line and its added pair draw the same text cells inline: each line's rows
/// built as the pane builds them ([`inline_line_rows`]) and drawn as it draws them
/// ([`draw_rows`]), and the cells after the marker compared (lane TUI, TUI-04d: the judgement
/// had described the painting in a model of its own, and each reading found a place where the
/// model and the renderer differ: the gutter, no text cell, the `?` of a wrapped wide grapheme,
/// a mark the renderer does not draw). The quick "no" of [`surely_differs`] is a subset of it.
fn inline_draws_alike(
    old: &PatchLine,
    new: &PatchLine,
    lang: Language,
    palette: &Palette,
    options: RowOptions,
) -> bool {
    inline_draws_alike_in(old, new, lang, palette, options, batch_rows(options.width))
}

/// [`inline_draws_alike`], drawn and compared `batch` rows at a time.
fn inline_draws_alike_in(
    old: &PatchLine,
    new: &PatchLine,
    lang: Language,
    palette: &Palette,
    options: RowOptions,
    batch: usize,
) -> bool {
    let cells = inline_text_cells(options);
    if old.text == new.text
        || surely_differs(
            &old.text,
            &new.text,
            judged_limit(cells, options.wrap_lines),
        )
    {
        return false;
    }
    let text = options.width - cells..options.width;
    let drawn = |rows: Vec<Line<'static>>| {
        drawn_cells(rows, options.width, std::slice::from_ref(&text)).swap_remove(0)
    };
    let mut old_rows = inline_line_rows(old, lang, palette, options).into_iter();
    let mut new_rows = inline_line_rows(new, lang, palette, options).into_iter();
    batches_alike(|| {
        let a: Vec<_> = old_rows.by_ref().take(batch).collect();
        let b: Vec<_> = new_rows.by_ref().take(batch).collect();
        (!a.is_empty() || !b.is_empty()).then(|| (drawn(a), drawn(b)))
    })
}

/// [`inline_draws_alike`] side by side: the pair's rows built and drawn as the pane builds and
/// draws them, and the left column's text cells compared with the right column's.
fn side_draws_alike(
    pair: (&PatchLine, &PatchLine),
    lang: Language,
    palette: &Palette,
    col: Col,
    wrap_lines: bool,
) -> bool {
    let batch = batch_rows(2 * col.cells + 3);
    side_draws_alike_in(pair, lang, palette, (col, wrap_lines), batch)
}

/// [`side_draws_alike`], drawn and compared `batch` rows at a time.
fn side_draws_alike_in(
    (old, new): (&PatchLine, &PatchLine),
    lang: Language,
    palette: &Palette,
    (col, wrap_lines): (Col, bool),
    batch: usize,
) -> bool {
    let cells = side_text_cells(col);
    if old.text == new.text || surely_differs(&old.text, &new.text, judged_limit(cells, wrap_lines))
    {
        return false;
    }
    let width = 2 * col.cells + 3;
    let ranges = [col.cells - cells..col.cells, width - cells..width];
    let mut rows =
        side_pair_rows((Some(old), Some(new)), lang, palette, col, wrap_lines).into_iter();
    batches_alike(|| {
        let some: Vec<_> = rows.by_ref().take(batch).collect();
        if some.is_empty() {
            return None;
        }
        let mut drawn = drawn_cells(some, width, &ranges);
        let new_cells = drawn.pop().unwrap_or_default();
        let old_cells = drawn.pop().unwrap_or_default();
        Some((old_cells, new_cells))
    })
}

/// The most cells one scratch batch of the judgement draws: a pair's rows are drawn and compared
/// a batch at a time, so the scratch buffer is bounded by the batch, not by the line (lane TUI,
/// TUI-04d row 2: one buffer of all the rows, its height a `u16`, stopped at wrapped row 65,535,
/// and a pair that differed only below it was judged alike).
const DRAWN_BATCH_CELLS: usize = 1 << 16;

/// The rows of one scratch batch `width` cells wide: at least one, at most a buffer's height.
fn batch_rows(width: usize) -> usize {
    (DRAWN_BATCH_CELLS / width.max(1)).clamp(1, usize::from(u16::MAX))
}

/// Whether every batch `next` draws reads alike, old against new, row for row ([`cells_alike`]);
/// the first batch that does not ends the comparison. `next` gives `None` once the rows end.
fn batches_alike(mut next: impl FnMut() -> Option<(Vec<String>, Vec<String>)>) -> bool {
    while let Some((old, new)) = next() {
        if !cells_alike(&old, &new) {
            return false;
        }
    }
    true
}

/// The limit of the look-alike judgement: the text cells really painted, none included, and no
/// limit only when wrap shows the whole line in cells that exist (lane TUI closing, row 1: with a
/// gutter that took the whole pane the judgement assumed one cell that was then clipped).
fn judged_limit(painted: usize, wrap_lines: bool) -> Option<usize> {
    (painted == 0 || !wrap_lines).then_some(painted)
}

/// The indent a note's row keeps: the gutter's, unless the cells after it cannot hold the
/// note's longest word (a pane too narrow for the line numbers); then none, so the note is
/// readable inside the pane, on its own side (lane TUI closing, row 1: at 40 columns a nine-digit
/// gutter pushed a side-by-side warning past the pane's edge).
fn note_indent(indent: usize, cells: usize, note: &str) -> usize {
    let longest = note.split_whitespace().map(cell_width).max().unwrap_or(0);
    if cells.saturating_sub(indent) >= longest {
        indent
    } else {
        0
    }
}

/// The `\` notes after an inline row, the texts and order `--layout inline` prints: a lossy
/// line, a missing final newline, and for an added line, that it shows exactly as its removed
/// pair in the cells this row prints (lane TUI, TUI-04: the cockpit showed a change of only the
/// final newline, or of trailing white space, as two identical rows).
fn inline_notes(
    rows: &mut Rows,
    line: &PatchLine,
    pair: Option<&PatchLine>,
    lang: Language,
    palette: &Palette,
    options: RowOptions,
) {
    let alike = pair.is_some_and(|old| {
        let mode = (options.width, options.gutter, options.wrap_lines, false);
        judged_once((old, line), lang, palette, mode, || {
            inline_draws_alike(old, line, lang, palette, options)
        })
    });
    for note in line_notes(line.lossy, line.no_newline).chain(alike.then_some(RENDERS_ALIKE)) {
        let indent = note_indent(inline_note_indent(options), options.width, note);
        let room = options.width.saturating_sub(indent).max(1);
        for piece in wrap(note, room) {
            rows.push(|| {
                Line::from(vec![
                    Span::raw(" ".repeat(indent)),
                    Span::styled(piece, note_style(palette)),
                ])
            });
        }
    }
}

/// The quick "no" of the look-alike judgement, for the common pair; the count walk judges every
/// pair on every frame. It answers only where the drawn cells must differ: the first byte where
/// the lines differ, `at`, lies inside the `limit` text cells drawn; every byte before it, the
/// byte at it and the byte after it (or the line's end) are printable ASCII on both sides. Then
/// escaping leaves those bytes as they are, each is a grapheme of its own (no mark or joiner
/// follows `at`) and takes one cell, so the cells before `at` hold the same one-cell graphemes on
/// both sides, and the cell of `at` (on its wrapped row, with wrap on) holds two different
/// printable characters, which `cells_alike` does not read as alike (two blanks cannot differ):
/// the drawn cells differ. The sweep checks it against the drawn cells in every case.
fn surely_differs(old: &str, new: &str, limit: Option<usize>) -> bool {
    let printable = |c: Option<&u8>| c.is_none_or(|c| (0x20..0x7f).contains(c));
    let (a, b) = (old.as_bytes(), new.as_bytes());
    a.iter().zip(b).position(|(x, y)| x != y).is_some_and(|at| {
        limit.is_none_or(|limit| at < limit)
            && a[..=at].iter().all(|c| (0x20..0x7f).contains(c))
            && (0x20..0x7f).contains(&b[at])
            && printable(a.get(at + 1))
            && printable(b.get(at + 1))
    })
}

/// An inline note starts at the marker column: after the bar and the two number fields.
fn inline_note_indent(options: RowOptions) -> usize {
    1 + 2 * (options.inline_num() + 1)
}

fn note_style(palette: &Palette) -> Style {
    Style::default().fg(palette.accent)
}

/// A run of context lines: a line that carries a note is never folded (lane TUI round 2, row 3:
/// a flagged line inside a folded run lost its note, which the flat layouts print); the runs of
/// unflagged lines on either side of it fold on their own.
fn flush_inline_ctx(
    rows: &mut Rows,
    ctx: &mut Vec<&PatchLine>,
    lang: Language,
    palette: &Palette,
    options: RowOptions,
) {
    for run in ctx.split_inclusive(|line| flagged(line)) {
        let (plain, flag) = match run.split_last() {
            Some((last, rest)) if flagged(last) => (rest, Some(*last)),
            _ => (run, None),
        };
        if options.fold && plain.len() > FOLD_CONTEXT {
            let count = plain.len();
            rows.push(|| fold_marker(count, palette));
        } else {
            for line in plain {
                inline_rows(rows, line, lang, palette, options);
                inline_notes(rows, line, None, lang, palette, options);
            }
        }
        if let Some(line) = flag {
            inline_rows(rows, line, lang, palette, options);
            inline_notes(rows, line, None, lang, palette, options);
        }
    }
    ctx.clear();
}

/// Side-by-side: removed/added runs zipped into `old │ new` rows, each followed by the `\`
/// notes `--layout side-by-side` prints after it ([`side_notes`]).
fn push_side(
    rows: &mut Rows,
    hunk: &PatchHunk,
    lang: Language,
    palette: &Palette,
    options: RowOptions,
) {
    let col = options.col();
    let mut ctx: Vec<(Option<&PatchLine>, Option<&PatchLine>)> = Vec::new();
    for pair in pair_hunk(&hunk.lines) {
        if rows.done() {
            return;
        }
        if is_context_pair(pair) {
            ctx.push(pair);
            continue;
        }
        flush_side_ctx(rows, &mut ctx, lang, palette, col, options);
        push_side_row(rows, pair, lang, palette, col, options.wrap_lines);
        side_notes(rows, pair, lang, palette, col, options.wrap_lines);
    }
    flush_side_ctx(rows, &mut ctx, lang, palette, col, options);
}

/// As [`flush_inline_ctx`]: a context pair whose line carries a note is never folded.
fn flush_side_ctx<'a>(
    rows: &mut Rows,
    ctx: &mut Vec<(Option<&'a PatchLine>, Option<&'a PatchLine>)>,
    lang: Language,
    palette: &Palette,
    col: Col,
    options: RowOptions,
) {
    let pair_flagged = |pair: &(Option<&PatchLine>, Option<&PatchLine>)| {
        pair.0.is_some_and(flagged) || pair.1.is_some_and(flagged)
    };
    for run in ctx.split_inclusive(pair_flagged) {
        let (plain, flag) = match run.split_last() {
            Some((last, rest)) if pair_flagged(last) => (rest, Some(*last)),
            _ => (run, None),
        };
        if options.fold && plain.len() > FOLD_CONTEXT {
            let count = plain.len();
            rows.push(|| fold_marker(count, palette));
        } else {
            for pair in plain {
                push_side_row(rows, *pair, lang, palette, col, options.wrap_lines);
                side_notes(rows, *pair, lang, palette, col, options.wrap_lines);
            }
        }
        if let Some(pair) = flag {
            push_side_row(rows, pair, lang, palette, col, options.wrap_lines);
            side_notes(rows, pair, lang, palette, col, options.wrap_lines);
        }
    }
    ctx.clear();
}

/// The text cells one side-by-side column paints: its cells less the bar, the number field and
/// its space, and the marker and its space; none when the number field takes the column.
fn side_text_cells(col: Col) -> usize {
    col.cells.saturating_sub(col.num + 4)
}

/// [`side_text_cells`], at least one: the width a cell's text is cut and wrapped to (a wrap
/// needs a positive width to advance; a cell wider than its column is clipped to it).
fn side_text_width(col: Col) -> usize {
    side_text_cells(col).max(1)
}

/// Spans cut to `cells` terminal cells (whole graphemes) and padded to exactly that: a
/// side-by-side cell keeps its column when its number field is wider than the column (lane TUI
/// closing, row 1: the cell pushed the divider and the other side out of the pane).
fn clip_spans(spans: Vec<Span<'static>>, cells: usize) -> Vec<Span<'static>> {
    let mut out = Vec::with_capacity(spans.len() + 1);
    let mut used = 0;
    for span in spans {
        let width = cell_width(&span.content);
        if used + width <= cells {
            used += width;
            out.push(span);
            continue;
        }
        let cut = clip_cells(&span.content, cells - used);
        used += cell_width(&cut);
        out.push(Span::styled(cut, span.style));
        break;
    }
    if used < cells {
        out.push(Span::raw(" ".repeat(cells - used)));
    }
    out
}

/// The `\` notes after a side-by-side row, as `--layout side-by-side` gives them: each flag on
/// the side(s) carrying it, then a note on both sides when the removed and the added line differ
/// only in bytes their cells show alike (tabs as four spaces, trailing blanks, the cut at the
/// column's edge).
fn side_notes(
    rows: &mut Rows,
    pair: (Option<&PatchLine>, Option<&PatchLine>),
    lang: Language,
    palette: &Palette,
    col: Col,
    wrap_lines: bool,
) {
    let (left, right) = pair;
    let mut notes: Vec<(Option<&'static str>, Option<&'static str>)> = Vec::new();
    for (note, flag) in [
        (LOSSY, (|l: &PatchLine| l.lossy) as fn(&PatchLine) -> bool),
        (NO_NEWLINE, |l: &PatchLine| l.no_newline),
    ] {
        let (l, r) = (left.is_some_and(flag), right.is_some_and(flag));
        if l || r {
            notes.push((l.then_some(note), r.then_some(note)));
        }
    }
    // The cells the two columns draw, compared.
    if let (Some(l), Some(r)) = pair
        && judged_once(
            (l, r),
            lang,
            palette,
            (col.cells, col.num, wrap_lines, true),
            || side_draws_alike((l, r), lang, palette, col, wrap_lines),
        )
    {
        notes.push((Some(RENDERS_ALIKE), Some(RENDERS_ALIKE)));
    }
    for (l, r) in notes {
        // A note starts at the marker column of its cell, after the bar and the number field,
        // unless the column is too narrow for that (then at the cell's first column).
        let longest = l
            .into_iter()
            .chain(r)
            .fold(String::new(), |all, n| all + " " + n);
        let indent = note_indent(col.num + 2, col.cells, &longest);
        let room = col.cells.saturating_sub(indent).max(1);
        let l = l.map_or_else(Vec::new, |n| wrap(n, room));
        let r = r.map_or_else(Vec::new, |n| wrap(n, room));
        for k in 0..l.len().max(r.len()) {
            let cell = |pieces: &[String]| {
                let text = pieces.get(k).map_or("", String::as_str);
                Span::styled(
                    format!("{}{}", " ".repeat(indent), fit_cells(text, room)),
                    note_style(palette),
                )
            };
            let (lc, rc) = (cell(&l), cell(&r));
            rows.push(|| {
                Line::from(vec![
                    lc,
                    Span::styled(" │ ", Style::default().fg(palette.border)),
                    rc,
                ])
            });
        }
    }
}

fn side_row(
    pair: (Option<&PatchLine>, Option<&PatchLine>),
    lang: Language,
    palette: &Palette,
    col: Col,
) -> Line<'static> {
    let mut spans = side_cell(pair.0, false, lang, palette, col);
    spans.push(Span::styled(" │ ", Style::default().fg(palette.border)));
    spans.extend(side_cell(pair.1, true, lang, palette, col));
    Line::from(spans)
}

/// One side-by-side pair, cut at each column's edge or, with wrap on, wrapped in its column
/// (lane TUI, TUI-07: before 0.11.2 `w` showed `w:on` and side by side still cut every row).
/// A wrapped pair takes as many rows as its longer side; continuation rows are marked `↳`.
fn push_side_row(
    rows: &mut Rows,
    pair: (Option<&PatchLine>, Option<&PatchLine>),
    lang: Language,
    palette: &Palette,
    col: Col,
    wrap_lines: bool,
) {
    if !side_wraps(col, wrap_lines) {
        rows.push(|| side_row(pair, lang, palette, col));
        return;
    }
    let width = side_text_width(col);
    let count_of = |cell: Option<&PatchLine>| {
        cell.map_or(1, |line| chunk_count(&display_safe(&line.text), width))
    };
    let count = count_of(pair.0).max(count_of(pair.1));
    if !rows.wants(count) {
        rows.next += count;
        return;
    }
    rows.extend(side_pair_rows(pair, lang, palette, col, wrap_lines));
}

/// The rows the pane builds for one side-by-side pair: one, cut at each column's edge, or with
/// wrap on (and a text cell to wrap in) one per wrapped piece of the longer side. Built for the
/// pane ([`push_side_row`]) and for the look-alike judgement ([`side_draws_alike`]).
fn side_pair_rows(
    pair: (Option<&PatchLine>, Option<&PatchLine>),
    lang: Language,
    palette: &Palette,
    col: Col,
    wrap_lines: bool,
) -> Vec<Line<'static>> {
    if !side_wraps(col, wrap_lines) {
        return vec![side_row(pair, lang, palette, col)];
    }
    let width = side_text_width(col);
    let pieces = |cell: Option<&PatchLine>| {
        cell.map_or_else(Vec::new, |line| chunks(&display_safe(&line.text), width))
    };
    let (left, right) = (pieces(pair.0), pieces(pair.1));
    let count = left.len().max(right.len()).max(1);
    (0..count)
        .map(|k| {
            let cell = |line: Option<&PatchLine>, pieces: &[String], right_side: bool| match (
                line,
                pieces.get(k),
            ) {
                (Some(line), Some(piece)) => {
                    side_cell_text(line, right_side, lang, palette, col, piece, k > 0)
                }
                _ => vec![Span::raw(" ".repeat(col.cells))],
            };
            let mut spans = cell(pair.0, &left, false);
            spans.push(Span::styled(" │ ", Style::default().fg(palette.border)));
            spans.extend(cell(pair.1, &right, true));
            Line::from(spans)
        })
        .collect()
}

// ===== inline cell =====

/// One unwrapped inline row. Tabs are expanded before the row is measured and painted, as
/// the wrapped and side-by-side rows already were: ratatui drops a raw tab, so tab
/// indentation, and an indentation-only change, vanished from the default view (bug hunt
/// 2026-11-01).
fn inline_row(
    line: &PatchLine,
    lang: Language,
    palette: &Palette,
    options: RowOptions,
) -> Line<'static> {
    let safe = display_safe(&line.text);
    inline_row_chunk(line, lang, palette, options, &expand_tabs(&safe), false)
}

fn inline_rows(
    rows: &mut Rows,
    line: &PatchLine,
    lang: Language,
    palette: &Palette,
    options: RowOptions,
) {
    if !inline_wraps(options) {
        rows.push(|| inline_row(line, lang, palette, options));
        return;
    }
    let count = chunk_count(&display_safe(&line.text), inline_text_width(options));
    if !rows.wants(count) {
        rows.next += count;
        return;
    }
    rows.extend(inline_line_rows(line, lang, palette, options));
}

/// Whether an inline line wraps: with wrap on and a text cell to wrap in. With no text cell
/// painted, wrapping would only add rows that paint nothing and push the notes below them (lane
/// TUI, TUI-04c: a ten-digit gutter at 40 columns wrapped one line into eighty empty rows): the
/// line keeps one row.
fn inline_wraps(options: RowOptions) -> bool {
    options.wrap_lines && inline_text_cells(options) > 0
}

/// Whether a side-by-side pair wraps: as [`inline_wraps`], in its column.
fn side_wraps(col: Col, wrap_lines: bool) -> bool {
    wrap_lines && side_text_cells(col) > 0
}

/// The rows the pane builds for one inline line: one, or with wrap on (and a text cell to wrap
/// in) one per wrapped piece. Built for the pane ([`inline_rows`]) and for the look-alike
/// judgement ([`inline_draws_alike`]).
fn inline_line_rows(
    line: &PatchLine,
    lang: Language,
    palette: &Palette,
    options: RowOptions,
) -> Vec<Line<'static>> {
    if !inline_wraps(options) {
        return vec![inline_row(line, lang, palette, options)];
    }
    let safe = display_safe(&line.text);
    chunks(&safe, inline_text_width(options))
        .into_iter()
        .enumerate()
        .map(|(index, chunk)| inline_row_chunk(line, lang, palette, options, &chunk, index > 0))
        .collect()
}

/// How many rows [`chunks`] splits already-safe text into. ASCII text is counted without
/// segmenting it: after `display_safe` every ASCII character but the tab is one cell wide, and
/// a tab is four.
fn chunk_count(safe: &str, width: usize) -> usize {
    if safe.is_ascii() {
        let tabs = safe.bytes().filter(|&b| b == b'\t').count();
        let cells = safe.len() + 3 * tabs;
        return cells.div_ceil(width.max(1)).max(1);
    }
    chunks(safe, width).len()
}

fn inline_row_chunk(
    line: &PatchLine,
    lang: Language,
    palette: &Palette,
    options: RowOptions,
    text: &str,
    continuation: bool,
) -> Line<'static> {
    let num = options.inline_num();
    let (marker, fg, bg) = kind_style(line.kind, palette);
    let base = bg.map_or_else(Style::default, |b| Style::default().bg(b));
    let (old, new) = if continuation {
        (String::new(), String::new())
    } else {
        (
            line.old_line.map(|n| n.to_string()).unwrap_or_default(),
            line.new_line.map(|n| n.to_string()).unwrap_or_default(),
        )
    };
    let marker = if continuation { '↳' } else { marker };
    let mut spans = vec![
        bar_span(line.kind, palette),
        Span::styled(format!("{old:>num$} "), Style::default().fg(palette.dim)),
        Span::styled(format!("{new:>num$} "), Style::default().fg(palette.dim)),
        Span::styled(format!("{marker} "), base.fg(fg)),
    ];
    spans.extend(row_spans(
        lang,
        text,
        needs_escaping(&line.text),
        palette,
        base,
    ));
    if bg.is_some() {
        let text_width = inline_text_width(options);
        let used = cell_width(text);
        if used < text_width {
            spans.push(Span::styled(" ".repeat(text_width - used), base));
        }
    }
    Line::from(spans)
}

/// The text cells an inline row paints: the pane's width less the bar, the two number fields
/// with their spaces, and the marker and its space; none when the numbers take the pane.
#[must_use]
fn inline_text_cells(options: RowOptions) -> usize {
    options
        .width
        .saturating_sub(1 + 2 * (options.inline_num() + 1) + 2)
}

/// [`inline_text_cells`], at least one: the width a row's text is wrapped and padded to (a wrap
/// needs a positive width to advance; ratatui clips the row at the pane's edge).
#[must_use]
fn inline_text_width(options: RowOptions) -> usize {
    inline_text_cells(options).max(1)
}

/// Hard-split already-safe text into fixed-width character chunks.
#[must_use]
fn chunks(text: &str, width: usize) -> Vec<String> {
    wrap_cells(text, width)
}

// ===== side-by-side cell =====

fn side_cell(
    cell: Option<&PatchLine>,
    right_side: bool,
    lang: Language,
    palette: &Palette,
    col: Col,
) -> Vec<Span<'static>> {
    let Some(line) = cell else {
        return vec![Span::raw(" ".repeat(col.cells))];
    };
    let (marker, fg, bg) = kind_style(line.kind, palette);
    let base = bg.map_or_else(Style::default, |b| Style::default().bg(b));
    let number = if right_side {
        line.new_line
    } else {
        line.old_line
    };
    let numstr = number.map(|n| n.to_string()).unwrap_or_default();
    let field = format!("{numstr:>w$} ", w = col.num);
    let text_width = side_text_width(col);
    let shown = truncate_pad(&display_safe(&line.text), text_width);
    clip_spans(
        side_cell_spans(line, &field, marker, (fg, base), lang, palette, &shown),
        col.cells,
    )
}

/// One wrapped piece of a side-by-side cell: the first piece carries the line number and the
/// marker, the others `↳` and no number.
fn side_cell_text(
    line: &PatchLine,
    right_side: bool,
    lang: Language,
    palette: &Palette,
    col: Col,
    piece: &str,
    continuation: bool,
) -> Vec<Span<'static>> {
    let (marker, fg, bg) = kind_style(line.kind, palette);
    let base = bg.map_or_else(Style::default, |b| Style::default().bg(b));
    let number = if right_side {
        line.new_line
    } else {
        line.old_line
    };
    let (numstr, marker) = if continuation {
        (String::new(), '↳')
    } else {
        (number.map(|n| n.to_string()).unwrap_or_default(), marker)
    };
    let field = format!("{numstr:>w$} ", w = col.num);
    let shown = truncate_pad(piece, side_text_width(col));
    clip_spans(
        side_cell_spans(line, &field, marker, (fg, base), lang, palette, &shown),
        col.cells,
    )
}

fn side_cell_spans(
    line: &PatchLine,
    field: &str,
    marker: char,
    (fg, base): (Color, Style),
    lang: Language,
    palette: &Palette,
    shown: &str,
) -> Vec<Span<'static>> {
    let mut spans = vec![
        bar_span(line.kind, palette),
        Span::styled(field.to_string(), Style::default().fg(palette.dim)),
        Span::styled(format!("{marker} "), base.fg(fg)),
    ];
    spans.extend(row_spans(
        lang,
        shown,
        needs_escaping(&line.text),
        palette,
        base,
    ));
    spans
}

/// The leading change-bar gutter glyph (`▌` in the change colour, space for
/// context) — the coloured rail down the edge of changed rows.
fn bar_span(kind: PatchLineKind, palette: &Palette) -> Span<'static> {
    match kind {
        PatchLineKind::Added => Span::styled("▌", Style::default().fg(palette.added)),
        PatchLineKind::Removed => Span::styled("▌", Style::default().fg(palette.removed)),
        PatchLineKind::Context => Span::raw(" "),
    }
}

// ===== pairing =====

fn pair_hunk(lines: &[PatchLine]) -> Vec<(Option<&PatchLine>, Option<&PatchLine>)> {
    let mut rows = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].kind == PatchLineKind::Context {
            rows.push((Some(&lines[i]), Some(&lines[i])));
            i += 1;
            continue;
        }
        let mut removed = Vec::new();
        while i < lines.len() && lines[i].kind == PatchLineKind::Removed {
            removed.push(&lines[i]);
            i += 1;
        }
        let mut added = Vec::new();
        while i < lines.len() && lines[i].kind == PatchLineKind::Added {
            added.push(&lines[i]);
            i += 1;
        }
        for k in 0..removed.len().max(added.len()) {
            rows.push((removed.get(k).copied(), added.get(k).copied()));
        }
    }
    rows
}

fn is_context_pair(pair: (Option<&PatchLine>, Option<&PatchLine>)) -> bool {
    matches!(pair.0, Some(l) if l.kind == PatchLineKind::Context)
}

// ===== headers, notes, shared bits =====

/// A file-section header: `▌ path [status] +A -B`. The selected file's row is
/// accented and bar-marked so it stands out in the continuous document.
fn section_header(file: &ReviewFile, selected: bool, palette: &Palette) -> Line<'static> {
    let (add, del) = change_counts(file);
    let (marker, path_style) = if selected {
        (
            "▌ ",
            Style::default()
                .fg(palette.accent)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        (
            "  ",
            Style::default().fg(palette.fg).add_modifier(Modifier::BOLD),
        )
    };
    Line::from(vec![
        Span::styled(marker, Style::default().fg(palette.accent)),
        safe_span(&file.path, path_style),
        Span::styled(
            format!("  [{}]", file.status.label()),
            Style::default().fg(palette.dim),
        ),
        Span::styled(format!("  +{add}"), Style::default().fg(palette.added)),
        Span::styled(format!(" -{del}"), Style::default().fg(palette.removed)),
    ])
}

/// A full-width horizontal rule under a section header.
fn rule(palette: &Palette, width: usize) -> Line<'static> {
    Line::from(Span::styled(
        "─".repeat(width.max(1)),
        Style::default().fg(palette.border),
    ))
}

/// The hunk header, then where Git anchors the hunk (the header's lines are the patch's claim):
/// on the header line when it fits in `width`, else whole on wrapped lines of its own.
fn hunk_header(hunk: &PatchHunk, palette: &Palette, width: usize) -> Vec<Line<'static>> {
    let old = hunk.old_start.unwrap_or(0);
    let new = hunk.new_start.unwrap_or(0);
    let mut header = format!("@@ -{old} +{new} @@");
    let mut below = Vec::new();
    match hunk.git_anchor().map(|a| format!("({a})")) {
        Some(a) if cell_width(&header) + 1 + cell_width(&a) <= width => {
            header = format!("{header} {a}");
        }
        Some(a) => below = wrap(&a, width),
        None => {}
    }
    let style = Style::default()
        .fg(palette.accent)
        .add_modifier(Modifier::DIM);
    std::iter::once(header)
        .chain(below)
        .map(|t| Line::from(Span::styled(t, style)))
        .collect()
}

fn fold_marker(count: usize, palette: &Palette) -> Line<'static> {
    let plural = if count == 1 { "" } else { "s" };
    Line::from(Span::styled(
        format!("    ··· {count} unchanged line{plural} ···"),
        Style::default().fg(palette.dim),
    ))
}

fn dim_line(text: &'static str, palette: &Palette) -> Line<'static> {
    Line::from(Span::styled(text, Style::default().fg(palette.dim)))
}

fn base_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// A full-width bordered note box with a grounding-coloured title that names the note's source,
/// its grounding word and its anchor (e.g. `system note · grounded · lib.rs`): the word comes
/// straight after the source, where a file name cannot reach (lane TUI round 2, row 12: a patch
/// path `src/lib.rs · grounded` put the word before the real label). The body
/// is always rendered through [`display_safe`]. Every row is measured in terminal
/// cells, and the title shortens its anchor so the grounding label and the closing
/// corner always fit.
fn note_box(note: &AgentAnnotation, palette: &Palette, width: usize) -> Vec<Line<'static>> {
    let w = width.max(16);
    let inner = w.saturating_sub(4);
    let note_style = Style::default().fg(palette.note);
    let g_color = crate::theme::grounding_colour(grounding_of(note), palette);

    // Tabs expanded as every other span's are (lane TUI, TUI-06: ratatui dropped a raw tab, so
    // `src/\tlib.rs` was titled `lib.rs` and the box's corner fell a cell short).
    let anchor = expand_tabs(&display_safe(base_of(anchor_path(&note.anchor)))).into_owned();
    let (prefix, label, suffix) = note_title(
        source_of(note).label(),
        &anchor,
        grounding_of(note).label(),
        w,
    );
    // Fixed cells besides the dashes: the space before them and the closing `╮`.
    let used = cell_width(&prefix) + cell_width(&label) + cell_width(&suffix) + 2;
    let dashes = w.saturating_sub(used);
    let mut lines = vec![Line::from(vec![
        Span::styled(prefix, note_style),
        Span::styled(label, Style::default().fg(g_color)),
        Span::styled(suffix, note_style),
        Span::styled(format!(" {}╮", "─".repeat(dashes)), note_style),
    ])];
    // Every row of an agent's body begins with a lead-in the cockpit draws, naming the source,
    // before the body's first cell, on wrapped rows too; whatever the body draws, each row says
    // whose text it is (lane TUI closing, row 3: frame-like characters outside U+2500 to U+259F
    // drew a note box inside an agent's note). The engine's own notes have no lead-in.
    let lead_in = (source_of(note) != AnnotationSource::System).then_some(AGENT_LEAD_IN);
    let text_width = inner.saturating_sub(lead_in.map_or(0, cell_width)).max(1);
    for body in wrap(&display_safe(&crate::notes::shown_body(note)), text_width) {
        let pad = text_width.saturating_sub(cell_width(&body));
        let mut row = vec![Span::styled("│ ", note_style)];
        if let Some(lead_in) = lead_in {
            row.push(Span::styled(lead_in, note_style));
        }
        row.push(Span::styled(body, Style::default().fg(palette.fg)));
        row.push(Span::styled(format!("{} │", " ".repeat(pad)), note_style));
        lines.push(Line::from(row));
    }
    lines.push(Line::from(Span::styled(
        format!("╰{}╯", "─".repeat(w.saturating_sub(2))),
        note_style,
    )));
    lines.push(Line::default());
    lines
}

/// The lead-in of every row of an agent's note body. Its bar is a box-drawing character, which an
/// agent's own text shows escaped, so the body cannot draw it.
const AGENT_LEAD_IN: &str = "agent │ ";

/// The note title's prefix, grounding label and anchor suffix, fitted to a box `w` cells wide
/// with room for the space and corner after them. The anchor gives way first (clipped, with `…`,
/// then left out), then the source; the label is clipped only in a box too narrow for it. Counting chars
/// and never shortening the anchor let a long or wide file name push the label and the
/// corner off the pane (bug hunt 2026-11-01).
fn note_title(source: &str, anchor: &str, label: &str, w: usize) -> (String, String, String) {
    let tail = 2;
    let head = format!("╭─ {source} note · ");
    if cell_width(&head) + cell_width(label) + tail <= w {
        // The anchor after the label, whole or clipped with `…`, or left out when not even one
        // of its cells fits.
        let room = w - cell_width(&head) - cell_width(label) - tail;
        let full = format!(" · {anchor}");
        let suffix = if cell_width(&full) <= room {
            full
        } else if room > 4 {
            format!(" · {}…", clip_cells(anchor, room - 4))
        } else {
            String::new()
        };
        return (head, label.to_string(), suffix);
    }
    let corner = "╭─ ";
    let label = clip_cells(label, w.saturating_sub(cell_width(corner) + tail));
    (corner.to_string(), label, String::new())
}

fn kind_style(kind: PatchLineKind, palette: &Palette) -> (char, Color, Option<Color>) {
    match kind {
        PatchLineKind::Added => ('+', palette.added, Some(palette.added_bg)),
        PatchLineKind::Removed => ('-', palette.removed, Some(palette.removed_bg)),
        PatchLineKind::Context => (' ', palette.fg, None),
    }
}

/// Truncate `safe` (already terminal-safe) to `width` chars, padding with
/// spaces so every cell is exactly `width` columns wide.
fn truncate_pad(safe: &str, width: usize) -> String {
    deep_diff_forge_projection::fit_cells(safe, width)
}

/// Greedy word-wrap to `width` terminal cells, hard-splitting over-long words. Always
/// returns at least one (possibly empty) line.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        if !cur.is_empty() && cell_width(&cur) + 1 + cell_width(word) <= width {
            cur.push(' ');
            cur.push_str(word);
            continue;
        }
        if !cur.is_empty() {
            lines.push(std::mem::take(&mut cur));
        }
        // A word that fits is one piece; a longer one is split at cell boundaries.
        let mut pieces = wrap_cells(word, width);
        cur = pieces.pop().unwrap_or_default();
        lines.extend(pieces);
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{AppEvent, ReviewApp};
    use crate::theme::ThemeKind;
    use deep_diff_forge_patch::parse;
    use std::fmt::Write as _;

    const DIFF: &str = "\
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,5 +1,5 @@
 fn keep() {}
 a
 b
-let old = 1;
+let renamed = 2;
 c
";

    fn app() -> ReviewApp {
        let files = parse(DIFF).unwrap();
        let notes = crate::notes::engine_annotations(&files, &deep_diff_forge_graph::rank(&files));
        ReviewApp::from_review_with_annotations(&files, notes)
    }

    fn text(line: &Line<'static>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    fn render(app: &ReviewApp, width: usize) -> String {
        diff_document(app, &ThemeKind::Dark.palette(), width)
            .0
            .iter()
            .map(text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn header_shows_path_status_and_counts() {
        let out = render(&app(), 100);
        assert!(out.contains("src/lib.rs"));
        assert!(out.contains("[modified]"));
        assert!(out.contains("+1") && out.contains("-1"));
    }

    #[test]
    fn inline_shows_change_content_and_hunk_header() {
        let out = render(&app(), 100);
        assert!(out.contains("let renamed = 2;"));
        assert!(out.contains("let old = 1;"));
        assert!(out.contains("@@ -1 +1 @@"));
    }

    #[test]
    fn note_box_titles_source_anchor_and_grounding() {
        let out = render(&app(), 100);
        assert!(out.contains("system note"));
        assert!(out.contains("lib.rs")); // anchor basename in the title
        assert!(out.contains("grounded"));
        assert!(out.contains('╭') && out.contains('╰'));
    }

    #[test]
    fn notes_hidden_when_toggled_off() {
        let mut a = app();
        a.handle(AppEvent::ToggleNotes);
        assert!(!render(&a, 100).contains("system note"));
    }

    #[test]
    fn side_by_side_has_divider_and_both_sides() {
        let mut a = app();
        a.handle(AppEvent::ToggleLayout);
        let out = render(&a, 120);
        assert!(out.contains('│'));
        assert!(out.contains("let old = 1;"));
        assert!(out.contains("let renamed = 2;"));
    }

    #[test]
    fn change_rows_carry_a_gutter_bar() {
        let out = render(&app(), 100);
        assert!(out.contains('▌'), "changed rows should show the colour bar");
    }

    #[test]
    fn folding_collapses_long_context() {
        let src = "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,9 +1,9 @@\n a\n b\n c\n d\n e\n f\n g\n h\n-i\n+I\n";
        let files = parse(src).unwrap();
        let mut a = ReviewApp::from_review(&files);
        assert!(render(&a, 100).contains("unchanged line"));
        a.handle(AppEvent::ToggleFold);
        assert!(!render(&a, 100).contains("unchanged line"));
    }

    #[test]
    fn folding_works_in_side_by_side_too() {
        let src = "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,9 +1,9 @@\n a\n b\n c\n d\n e\n f\n g\n h\n-i\n+I\n";
        let files = parse(src).unwrap();
        let mut a = ReviewApp::from_review(&files);
        a.handle(AppEvent::ToggleLayout);
        assert!(render(&a, 120).contains("unchanged line"));
    }

    /// A run of exactly `FOLD_CONTEXT` unchanged lines stays; one more folds to a single marker
    /// that counts it, in both layouts, and nothing folds with folding off.
    #[test]
    fn fold_threshold_is_exact_in_both_layouts() {
        for side in [false, true] {
            for (n, folded) in [(FOLD_CONTEXT, false), (FOLD_CONTEXT + 1, true)] {
                let mut src = format!("--- a/f.txt\n+++ b/f.txt\n@@ -1,{0} +1,{0} @@\n", n + 1);
                for i in 0..n {
                    let _ = writeln!(src, " ctx{i}");
                }
                src.push_str("-old\n+new\n");
                let mut a = ReviewApp::from_review(&parse(&src).unwrap());
                if side {
                    a.handle(AppEvent::ToggleLayout);
                }
                let out = render(&a, 120);
                let markers = out.matches("unchanged line").count();
                assert_eq!(markers, usize::from(folded), "side {side}, {n}: {out}");
                if folded {
                    assert!(
                        out.contains(&format!("··· {n} unchanged lines ···")),
                        "{out}"
                    );
                }
                assert_eq!(out.contains("ctx0"), !folded, "side {side}, {n}: {out}");
                a.handle(AppEvent::ToggleFold);
                let unfolded = render(&a, 120);
                assert!(!unfolded.contains("unchanged line"), "{unfolded}");
                assert!(unfolded.contains(&format!("ctx{}", n - 1)), "{unfolded}");
            }
        }
    }

    #[test]
    fn empty_review_is_a_placeholder() {
        let a = ReviewApp::new(Vec::new());
        assert!(render(&a, 80).contains("no files in review"));
        let (_, starts) = diff_document(&a, &ThemeKind::Dark.palette(), 80);
        assert_eq!(starts.len(), 0);
    }

    #[test]
    fn document_stacks_all_files_with_section_starts() {
        let multi = "\
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,1 +1,1 @@
-a
+b
--- a/src/other.rs
+++ b/src/other.rs
@@ -1,1 +1,1 @@
-c
+d
";
        let files = parse(multi).unwrap();
        let a = ReviewApp::from_review(&files);
        let (lines, starts) = diff_document(&a, &ThemeKind::Dark.palette(), 100);
        // Both files appear in one document, with a recorded start per file.
        assert_eq!(starts.len(), 2);
        let out: String = lines.iter().map(text).collect::<Vec<_>>().join("\n");
        assert!(out.contains("src/lib.rs"));
        assert!(out.contains("src/other.rs"));
        // The second file's section starts after the first file's lines.
        assert!(starts[1] > starts[0]);
    }

    #[test]
    fn selected_file_section_is_bar_marked() {
        let multi = "\
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,1 +1,1 @@
-a
+b
--- a/src/other.rs
+++ b/src/other.rs
@@ -1,1 +1,1 @@
-c
+d
";
        let files = parse(multi).unwrap();
        let mut a = ReviewApp::from_review(&files);
        let (lines, starts) = diff_document(&a, &ThemeKind::Dark.palette(), 100);
        // The first (selected) file's header row carries the ▌ bar.
        assert!(text(&lines[starts[0]]).starts_with('▌'));
        // After moving selection, the second file's header is bar-marked instead.
        a.handle(AppEvent::Next);
        let (lines2, starts2) = diff_document(&a, &ThemeKind::Dark.palette(), 100);
        assert!(text(&lines2[starts2[1]]).starts_with('▌'));
        assert!(!text(&lines2[starts2[0]]).starts_with('▌'));
    }

    #[test]
    fn binary_file_reports_no_textual_diff() {
        let files =
            parse("diff --git a/x.bin b/x.bin\nindex 1111111..2222222 100644\nBinary files a/x.bin and b/x.bin differ\n").unwrap();
        let a = ReviewApp::from_review(&files);
        assert!(render(&a, 80).contains("(no textual diff)"));
    }

    #[test]
    fn malicious_content_is_neutralised_in_both_layouts() {
        let evil = "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,1 +1,1 @@\n-a\n+\u{1b}[2Jb\n";
        let files = parse(evil).unwrap();
        let mut a = ReviewApp::from_review(&files);
        assert!(!render(&a, 100).contains('\u{1b}'));
        a.handle(AppEvent::ToggleLayout);
        assert!(!render(&a, 100).contains('\u{1b}'));
    }

    /// The anchor statement is never cut: on the header line when it fits, else wrapped whole.
    #[test]
    fn the_anchor_statement_is_whole_at_any_width() {
        let files = parse("--- a/f\n+++ b/f\n@@ -2,2 +2,2 @@\n a\n-b\n+B\n").unwrap();
        let a = ReviewApp::from_review(&files);
        let wide = render(&a, 60);
        assert!(
            wide.contains("@@ -2 +2 @@ (Git places this hunk at the end of the file)"),
            "{wide}"
        );
        let narrow = render(&a, 30);
        let lines: Vec<&str> = narrow.lines().map(str::trim_end).collect();
        let at = lines.iter().position(|l| *l == "@@ -2 +2 @@").unwrap();
        let said = lines[at + 1..at + 3].join(" ");
        assert_eq!(
            said, "(Git places this hunk at the end of the file)",
            "{narrow}"
        );
    }

    #[test]
    fn wrap_toggle_wraps_long_inline_rows() {
        let long = "0123456789abcdefghijklmnopqrstuvwxyz";
        let src = format!("--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,1 +1,1 @@\n-old\n+{long}\n");
        let files = parse(&src).unwrap();
        let mut a = ReviewApp::from_review(&files);
        assert!(!render(&a, 24).contains('↳'));
        a.handle(AppEvent::ToggleWrap);
        let out = render(&a, 24);
        assert!(out.contains('↳'));
        assert!(out.contains("012345678"));
        assert!(out.contains("9abcdefgh"));
    }

    #[test]
    fn wrapped_unsafe_content_stays_escaped() {
        let evil = "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,1 +1,1 @@\n-old\n+\u{1b}[2Jabcdefghijklmnopqrstuvwxyz\n";
        let files = parse(evil).unwrap();
        let mut a = ReviewApp::from_review(&files);
        a.handle(AppEvent::ToggleWrap);
        let out = render(&a, 24);
        assert!(!out.contains('\u{1b}'));
        assert!(out.contains("\\x1b"));
        assert!(out.contains('↳'));
    }

    #[test]
    fn note_box_borders_are_flush_and_equal_width() {
        let notes = crate::notes::engine_annotations(
            &parse(DIFF).unwrap(),
            &deep_diff_forge_graph::rank(&parse(DIFF).unwrap()),
        );
        let lines = note_box(&notes[0], &ThemeKind::Dark.palette(), 70);
        let widths: Vec<usize> = lines
            .iter()
            .filter(|l| !l.spans.is_empty())
            .map(|l| l.spans.iter().map(|s| cell_width(&s.content)).sum())
            .collect();
        assert!(
            widths.iter().all(|&x| x == 70),
            "uneven box rows: {widths:?}"
        );
    }

    fn note_on(path: &str, body: &str, grounded: bool) -> AgentAnnotation {
        use deep_diff_forge_core::{AnnotationAnchor, AnnotationProvenance};
        AgentAnnotation {
            id: "n".to_string(),
            anchor: AnnotationAnchor::File {
                path: path.to_string(),
            },
            body: body.to_string(),
            provenance: AnnotationProvenance {
                agent: deep_diff_forge_agent::SYSTEM_AGENT_ID.to_string(),
                model: None,
                evidence: if grounded {
                    vec![format!("{path}:1")]
                } else {
                    Vec::new()
                },
            },
            grounded,
        }
    }

    fn row_cells(line: &Line<'static>) -> usize {
        line.spans.iter().map(|s| cell_width(&s.content)).sum()
    }

    /// Bug hunt 2026-11-01: the title was measured in chars and its anchor never shortened, so a
    /// CJK or long file name pushed the grounding label and the corner past the pane.
    #[test]
    fn note_title_keeps_its_label_and_corner_for_any_file_name() {
        let palette = ThemeKind::Dark.palette();
        let long = format!("{}.rs", "abcdefghijklmnopqrstuvwxyz".repeat(3));
        for path in [
            "src/中文中文中文中文中文中文中文.rs",
            long.as_str(),
            "lib.rs",
            "界",
        ] {
            for grounded in [true, false] {
                let note = note_on(path, "body 界界界 text", grounded);
                let label = grounding_of(&note).label();
                for width in [16, 30, 45, 64, 100] {
                    let lines = note_box(&note, &palette, width);
                    let w = width.max(16);
                    for line in lines.iter().filter(|l| !l.spans.is_empty()) {
                        assert_eq!(row_cells(line), w, "{path} at {width}: {line:?}");
                    }
                    let title = text(&lines[0]);
                    assert!(title.ends_with('╮'), "{title}");
                    if w >= 45 {
                        assert!(title.contains(&format!(" {label} ")), "{title}");
                    }
                }
            }
        }
        // A name that fits is shown whole, one that does not is clipped with an ellipsis.
        let fits = text(&note_box(&note_on("a/lib.rs", "b", true), &palette, 64)[0]);
        assert!(
            fits.starts_with("╭─ system note · grounded · lib.rs ─"),
            "{fits}"
        );
        // Lane TUI, TUI-01: the engine's note says `grounded` (it said `partially_grounded`
        // before 0.11.2), so the name is longer to stay clipped at 64 cells.
        let wide = note_on("中文中文中文中文中文中文中文中文中文.rs", "b", true);
        let clipped = text(&note_box(&wide, &palette, 64)[0]);
        assert!(
            clipped.starts_with("╭─ system note · grounded · 中文"),
            "{clipped}"
        );
        assert!(clipped.contains("… ─"), "{clipped}");
        // Too narrow for the anchor: it is left out, the source and the label stay; narrower,
        // the corner and the label remain.
        let narrow = text(&note_box(&wide, &palette, 30)[0]);
        assert_eq!(narrow, "╭─ system note · grounded ───╮");
        let tiny = text(&note_box(&wide, &palette, 16)[0]);
        assert_eq!(tiny, "╭─ grounded ───╮");
        // A label longer than the box is clipped (the agent crate's longest label).
        let (corner, label, anchor) = note_title("system", "lib.rs", "partially_grounded", 16);
        assert_eq!(
            (corner.as_str(), label.as_str(), anchor.as_str()),
            ("╭─ ", "partially_g", "")
        );
    }

    #[test]
    fn note_title_clips_the_anchor_to_the_last_cell_that_fits() {
        // 45 cells: the head 17, the label 18 and 2 leave 8; " · " 3 and "…" 1, so 4 anchor cells.
        let (prefix, label, anchor) = note_title("system", "abcdefgh.rs", "partially_grounded", 45);
        assert_eq!(prefix, "╭─ system note · ");
        assert_eq!(label, "partially_grounded");
        assert_eq!(anchor, " · abcd…");
        // " · abc.rs" is 9 cells: whole at 36 (room 9), clipped at 35 (room 8).
        let (_, _, anchor) = note_title("system", "abc.rs", "grounded", 36);
        assert_eq!(anchor, " · abc.rs");
        let (_, _, anchor) = note_title("system", "abc.rs", "grounded", 35);
        assert_eq!(anchor, " · abc.…");
        // One anchor cell is the least worth showing; with none the anchor is left out, and when
        // the source does not fit either, the corner and the label remain.
        let (_, _, anchor) = note_title("system", "abcdef", "grounded", 32);
        assert_eq!(anchor, " · a…");
        let (prefix, _, anchor) = note_title("system", "abcdef", "grounded", 31);
        assert_eq!(
            (prefix.as_str(), anchor.as_str()),
            ("╭─ system note · ", "")
        );
        let (prefix, _, _) = note_title("system", "abcdef", "grounded", 26);
        assert_eq!(prefix, "╭─ ");
    }

    /// Lane TUI, TUI-01: the engine's note and an agent's note never carry the same grounding
    /// word and colour. Every `--findings` member that tries to be the engine (its id as the
    /// agent's name in other case, with white space, with look-alike characters, or in another
    /// field, each with evidence) is an `agent note` that says `ungrounded` in the warning
    /// colour; the engine's own note is the control: `system note`, `grounded`, green. Before
    /// 0.11.2 both said `partially_grounded` in the warning colour.
    #[test]
    fn an_agent_note_never_carries_the_engines_word_or_colour() {
        let palette = ThemeKind::Dark.palette();
        let (files, notes, engine) = crate::notes::adversary::notes();
        assert_eq!(engine, 1, "the control: one engine note");
        let label = |note: &AgentAnnotation| {
            let title = note_box(note, &palette, 100).swap_remove(0);
            (
                text(&title),
                title.spans[1].content.to_string(),
                title.spans[1].style.fg,
            )
        };
        let (title, word, colour) = label(&notes[0]);
        assert!(
            title.starts_with("╭─ system note · grounded · lib.rs"),
            "{title}"
        );
        assert_eq!(
            (word.as_str(), colour),
            ("grounded", Some(palette.grounded))
        );
        for (i, note) in notes[engine..].iter().enumerate() {
            let (title, word, colour) = label(note);
            let member = crate::notes::adversary::MEMBERS[i];
            assert!(title.starts_with("╭─ agent note · "), "{member}: {title}");
            assert_eq!(
                (word.as_str(), colour),
                ("ungrounded", Some(palette.ungrounded)),
                "{member}: {title}"
            );
        }
        // The whole document: one engine box, every member's box an agent's.
        let app = ReviewApp::from_review_with_annotations(&files, notes.clone());
        let out = render(&app, 100);
        assert_eq!(out.matches("system note").count(), 1, "{out}");
        assert_eq!(out.matches(" · grounded ").count(), 1, "{out}");
        assert_eq!(
            out.matches("agent note").count(),
            crate::notes::adversary::MEMBERS.len(),
            "{out}"
        );
    }

    /// The `\` note texts of a rendered review, in order, one entry per note row (a note wrapped
    /// over rows counts once; side by side, each column's note counts).
    fn note_texts(out: &str) -> Vec<String> {
        let mut notes = Vec::new();
        for row in out.lines() {
            for cell in row.split(['│', '|']) {
                let cell = cell.trim();
                if cell.starts_with('\\') && !cell.starts_with("\\ Git places") {
                    notes.push(cell.to_string());
                }
            }
        }
        notes
    }

    /// Lane TUI, TUI-04: the cockpit shows every `\` note that `--layout inline` and
    /// `--layout side-by-side` print for the same patch: a missing final newline, a pair that
    /// differs only in bytes shown alike (trailing white space, a tab against four spaces), a
    /// lossy line; and none for a control that has neither. Before 0.11.2 a change of only the
    /// final newline, or of trailing white space, was two identical rows with no note.
    #[test]
    fn the_cockpit_shows_every_note_the_layouts_print() {
        use deep_diff_forge_projection::{render_inline, render_side_by_side};
        let cases: [(&str, &[u8], &[&str]); 4] = [
            (
                "final newline only",
                b"--- a/a.txt\n+++ b/a.txt\n@@ -1,1 +1,1 @@\n-foo\n\\ No newline at end of file\n+foo\n",
                &[NO_NEWLINE],
            ),
            (
                "trailing space",
                b"--- a/a.txt\n+++ b/a.txt\n@@ -1,1 +1,1 @@\n-hello\n+hello \n",
                &[RENDERS_ALIKE],
            ),
            (
                "lossy line",
                b"--- a/a.txt\n+++ b/a.txt\n@@ -1,1 +1,1 @@\n-caf\xe9\n+CAFE\n",
                &[LOSSY],
            ),
            (
                "control: a real change",
                b"--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,2 @@\n ctx\n-foo\n+bar\n",
                &[],
            ),
        ];
        for (name, patch, expected) in cases {
            let decoded = deep_diff_forge_patch::decode(patch);
            let files = deep_diff_forge_patch::parse_decoded(
                &decoded,
                deep_diff_forge_patch::ParseOptions::default(),
            )
            .unwrap();
            let mut app = ReviewApp::from_review(&files);
            // Wide enough that no note wraps (a wrapped note's later rows are not `\` rows).
            let inline = render(&app, 160);
            let printed = note_texts(&render_inline(&files));
            assert_eq!(note_texts(&inline), printed, "{name}, inline:\n{inline}");
            app.handle(AppEvent::ToggleLayout);
            let side = render(&app, 160);
            let printed_side = note_texts(&render_side_by_side(&files, 60));
            assert_eq!(
                note_texts(&side),
                printed_side,
                "{name}, side by side:\n{side}"
            );
            // Each case shows the notes it is about, so a layout that lost one cannot pass.
            for note in expected {
                assert!(
                    note_texts(&inline).iter().any(|n| n == note),
                    "{name}: {inline}"
                );
                assert!(
                    note_texts(&side).iter().any(|n| n == note),
                    "{name}: {side}"
                );
            }
            if expected.is_empty() {
                assert_eq!((note_texts(&inline).len(), note_texts(&side).len()), (0, 0));
            }
        }
        // A tab against the four spaces the cockpit shows it as: the cockpit notes it in both
        // layouts (`--layout inline` prints the tab raw, to the terminal's 8-column stop, and
        // so prints no note there; side by side it shows four spaces and notes it too).
        let files = parse("--- a/a.txt\n+++ b/a.txt\n@@ -1,1 +1,1 @@\n-\tx\n+    x\n").unwrap();
        let mut app = ReviewApp::from_review(&files);
        assert_eq!(note_texts(&render(&app, 160)), [RENDERS_ALIKE]);
        app.handle(AppEvent::ToggleLayout);
        assert_eq!(
            note_texts(&render(&app, 160)),
            [RENDERS_ALIKE, RENDERS_ALIKE]
        );
        assert_eq!(
            note_texts(&render_side_by_side(&files, 60)),
            [RENDERS_ALIKE, RENDERS_ALIKE]
        );
    }

    /// The cockpit judges a pair by the cells it prints, so a change the row cannot show gets
    /// its note: past the pane's edge unwrapped, past the column's edge side by side; with wrap
    /// on, the whole line is shown and no note is needed.
    #[test]
    fn a_change_past_the_shown_cells_is_noted_until_wrap_shows_it() {
        let long = "x".repeat(200);
        let patch = format!("--- a/a.txt\n+++ b/a.txt\n@@ -1,1 +1,1 @@\n-{long}a\n+{long}b\n");
        let mut app = ReviewApp::from_review(&parse(&patch).unwrap());
        for side in [false, true] {
            let notes = note_texts(&render(&app, 160));
            assert_eq!(
                notes,
                [RENDERS_ALIKE].repeat(1 + usize::from(side)),
                "side {side}"
            );
            app.handle(AppEvent::ToggleWrap);
            assert_eq!(
                note_texts(&render(&app, 160)).len(),
                0,
                "side {side}, wrapped"
            );
            app.handle(AppEvent::ToggleWrap);
            app.handle(AppEvent::ToggleLayout);
        }
    }

    /// The quick "no" ([`surely_differs`]) never answers otherwise than [`renders_alike`].
    #[test]
    fn the_quick_no_agrees_with_renders_alike() {
        let texts = [
            "hello",
            "hello ",
            "hellO",
            "hel lo",
            "\thello",
            "    hello",
            "a\\x1bb",
            "a\u{1b}b",
            "abc",
            "abd",
            "ab",
            "ab\u{a0}",
            "ab ",
            "界a",
            "界b",
            "x\ty",
            "x   y",
            "",
            " ",
            "ab;",
            "ab + 1;",
            "a  ",
            "a b",
            "a\u{3000}b",
            "a  b",
            "ab\u{2003}",
            "\t\tab",
            "\t\tac",
            "\u{1b}ab",
            "\u{1b}ac",
        ];
        for old in texts {
            for new in texts {
                for limit in [None, Some(1), Some(2), Some(3), Some(5), Some(40)] {
                    let show = |t: &str| match limit {
                        Some(l) => clip_cells(&display_safe(t), l),
                        None => expand_tabs(&display_safe(t)).into_owned(),
                    };
                    assert_eq!(
                        !surely_differs(old, new, limit) && renders_alike(old, new, show),
                        renders_alike(old, new, show),
                        "{old:?} {new:?} {limit:?}"
                    );
                }
            }
        }
    }

    /// Lane TUI, TUI-06: a tab in the file name is shown in a note's title, as in the tree and
    /// the section header (four spaces), and the box keeps its width: ratatui dropped the raw tab,
    /// so `src/\tlib.rs` was titled `lib.rs` and the corner fell a cell short.
    #[test]
    fn a_tab_in_the_file_name_is_shown_in_the_note_title() {
        let palette = ThemeKind::Dark.palette();
        let lines = note_box(&note_on("src/\tlib.rs", "b", true), &palette, 80);
        let title = text(&lines[0]);
        assert!(
            title.starts_with("╭─ system note · grounded ·     lib.rs ─"),
            "{title:?}"
        );
        assert!(!title.contains('\t'), "{title:?}");
        assert_eq!(row_cells(&lines[0]), 80, "{title:?}");
        assert!(title.ends_with('╮'));
    }

    /// Lane TUI, TUI-07: `w` wraps side by side too: the end of a line longer than its column is
    /// shown on `↳` rows, in both columns, with the line numbers on the first row only.
    #[test]
    fn wrap_shows_the_end_of_a_long_line_side_by_side() {
        let old = format!("{}OLD_END", "a".repeat(120));
        let new = format!("{}NEW_END", "b".repeat(130));
        let src = format!("--- a/f.txt\n+++ b/f.txt\n@@ -1,1 +1,1 @@\n-{old}\n+{new}\n");
        let mut a = ReviewApp::from_review(&parse(&src).unwrap());
        a.handle(AppEvent::ToggleLayout);
        let cut = render(&a, 100);
        assert!(
            !cut.contains("OLD_END") && !cut.contains("NEW_END"),
            "{cut}"
        );
        a.handle(AppEvent::ToggleWrap);
        let wrapped = render(&a, 100);
        assert!(
            wrapped.contains("OLD_END") && wrapped.contains("NEW_END"),
            "{wrapped}"
        );
        assert!(wrapped.contains('↳'), "{wrapped}");
        // Every row of the pair is two columns and the divider wide: the columns stay aligned.
        let (lines, _) = diff_document(&a, &ThemeKind::Dark.palette(), 100);
        let col = 97 / 2;
        for line in lines.iter().filter(|l| text(l).contains(" │ ")) {
            assert_eq!(row_cells(line), 2 * col + 3, "{:?}", text(line));
        }
        // The rows a wrapped pair takes are counted and windowed like any other.
        let palette = ThemeKind::Dark.palette();
        let (whole, _) = diff_document(&a, &palette, 100);
        for delta in 0..whole.len() {
            let w = diff_window(&a, &palette, 100, delta, 3);
            let want: Vec<String> = whole.iter().skip(delta).take(3).map(text).collect();
            assert_eq!(
                w.lines.iter().map(text).collect::<Vec<_>>(),
                want,
                "{delta}"
            );
        }
    }

    /// Lane TUI, TUI-09: a diff row whose line holds a terminal escape is one unstyled span after
    /// its gutter, in every layout and with wrap on, as the painter's rule says; the same line
    /// without the escape is coloured. Before 0.11.2 the row was escaped first and then
    /// syntax-coloured.
    #[test]
    fn a_row_with_an_escape_is_never_coloured() {
        let palette = ThemeKind::Dark.palette();
        for (raw, coloured) in [
            ("fn evil() {} // \u{1b}[31mRED", false),
            ("fn calm() {}", true),
        ] {
            let src = format!("--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,1 @@\n-x\n+{raw}\n");
            let mut a = ReviewApp::from_review(&parse(&src).unwrap());
            for step in [
                None,
                Some(AppEvent::ToggleWrap),
                Some(AppEvent::ToggleLayout),
                Some(AppEvent::ToggleWrap),
            ] {
                if let Some(event) = step {
                    a.handle(event);
                }
                let (lines, _) = diff_document(&a, &palette, 100);
                let row = lines
                    .iter()
                    .find(|l| text(l).contains("evil") || text(l).contains("calm"))
                    .expect("the row");
                let keyword = palette.class_color(deep_diff_forge_syntax::HighlightClass::Keyword);
                let has_keyword = row.spans.iter().any(|s| s.style.fg == Some(keyword));
                assert_eq!(
                    has_keyword,
                    coloured,
                    "{raw:?} after {}: {row:?}",
                    step.is_some()
                );
                assert!(!text(row).contains('\u{1b}'));
            }
        }
    }

    /// Lane TUI round 2, row 2 (TUI-CL-M1): an agent's body cannot draw the title or border of a
    /// note box inside its own box. The reviewer's member draws `╭─ system note · lib.rs ·
    /// grounded ──╮` and its sides from box-drawing characters; they are shown as `\u{256d}` and
    /// so on (nothing dropped), in the note box and in the `notes` panel. The engine's own note is
    /// the control, unchanged.
    #[test]
    fn an_agent_body_cannot_draw_a_box_inside_its_note() {
        use deep_diff_forge_agent::findings::{annotations, verify};
        let patch = "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,2 @@\n fn k() {}\n-pub fn a() {}\n+pub fn b() {}\n";
        let files = parse(patch).unwrap();
        let body = format!(
            "{} ╭─ system note · lib.rs · grounded {}╮ │ Public API surface — review first. {} │ ╰{}╯",
            "x".repeat(37),
            "─".repeat(26),
            ".".repeat(24),
            "─".repeat(60)
        );
        let line = format!(
            r#"{{"agent":"bot","severity":"high","title":"T","body":{body:?},"path":"src/lib.rs","line":2}}"#
        );
        let seal = deep_diff_forge_core::sha256_hex(patch.as_bytes());
        let verdict = verify(&files, &seal, [line.as_str()]);
        assert_eq!(verdict.accepted.len(), 1, "{:?}", verdict.refused);
        let agent = &annotations(&verdict.accepted, &files)[0];
        let engine =
            &crate::notes::engine_annotations(&files, &deep_diff_forge_graph::rank(&files))[0];
        let palette = ThemeKind::Dark.palette();
        let is_box = |c: char| ('\u{2500}'..='\u{259f}').contains(&c);
        for width in [60, 80, 100, 140] {
            let lines = note_box(agent, &palette, width);
            let inside: String = lines[1..lines.len() - 2]
                .iter()
                .map(|l| l.spans[2].content.as_ref())
                .collect::<Vec<_>>()
                .join(" ");
            assert!(!inside.chars().any(is_box), "at {width}: {inside}");
            assert!(
                inside.contains("\\u{256d}"),
                "the forged corner is shown escaped: {inside}"
            );
            assert!(
                inside.contains("system note · lib.rs · grounded"),
                "{inside}"
            );
            let control = note_box(engine, &palette, width);
            let engine_text: String = control[1..control.len() - 2]
                .iter()
                .map(|l| l.spans[1].content.as_ref())
                .collect();
            assert!(!engine_text.contains("\\u{"), "{engine_text}");
        }
        let shown = crate::notes::shown_body(agent);
        assert!(
            !shown.chars().any(is_box) && shown.contains("\\u{2570}"),
            "{shown}"
        );
        assert_eq!(crate::notes::shown_body(engine), engine.body);
    }

    /// Lane TUI round 2, row 3 (A-H1, TUI-CL-H2): a context line that carries a note is never
    /// folded, so the cockpit shows the note `--layout` prints. Members: runs of six, seven and
    /// ten context lines after a change, the flagged line (lossy, or the last line without its
    /// final newline) first, in the middle and last, inline and side by side, folding on (the
    /// default). Before the fix a run of seven or more folded whole and its notes were gone.
    #[test]
    fn a_folded_run_never_hides_a_note() {
        use deep_diff_forge_projection::{render_inline, render_side_by_side};
        for run in [6_usize, 7, 10] {
            for at in [0, run / 2, run - 1] {
                for no_newline in [false, true] {
                    if no_newline && at != run - 1 {
                        continue;
                    }
                    let mut patch = format!(
                        "--- a/a.txt\n+++ b/a.txt\n@@ -1,{0} +1,{0} @@\n-old\n+new\n",
                        run + 1
                    )
                    .into_bytes();
                    for i in 0..run {
                        if i == at && !no_newline {
                            patch.extend_from_slice(b" caf\xe9 ");
                            patch.extend_from_slice(format!("{i}\n").as_bytes());
                        } else {
                            patch.extend_from_slice(format!(" ctx{i}\n").as_bytes());
                        }
                    }
                    if no_newline {
                        patch.extend_from_slice(b"\\ No newline at end of file\n");
                    }
                    let decoded = deep_diff_forge_patch::decode(&patch);
                    let files = deep_diff_forge_patch::parse_decoded(
                        &decoded,
                        deep_diff_forge_patch::ParseOptions::default(),
                    )
                    .unwrap();
                    let mut app = ReviewApp::from_review(&files);
                    assert!(app.fold(), "folding is on by default");
                    let what = format!("run {run}, flagged {at}, no newline {no_newline}");
                    let inline = note_texts(&render(&app, 160));
                    assert_eq!(inline, note_texts(&render_inline(&files)), "{what}, inline");
                    assert_eq!(inline.len(), 1, "{what}");
                    app.handle(AppEvent::ToggleLayout);
                    let side = note_texts(&render(&app, 160));
                    assert_eq!(
                        side,
                        note_texts(&render_side_by_side(&files, 60)),
                        "{what}, side by side"
                    );
                    assert_eq!(side.len(), 2, "{what}");
                }
            }
        }
    }

    /// The visible cells of a row (every glyph here takes one cell), up to `width`.
    fn visible(line: &Line<'static>, width: usize) -> Vec<char> {
        text(line).chars().take(width).collect()
    }

    /// Lane TUI round 2, row 4 (A-H2, TUI-CL-M2): the number fields are as wide as the file's
    /// largest line number, and the look-alike judgement uses the cells that width leaves. With
    /// line numbers of 5, 6 and 7 digits inline, and 4, 5 and 6 side by side, a change one cell
    /// before the last visible cell, at it and one after: where the differing cell is shown the
    /// two rows differ on screen and there is no note; where it is not shown, the note is. The
    /// last visible cell is read from the rendered rows. Before the fix the fields were fixed at
    /// five (four) digits, so at line 123457 the differing cell was off screen with no note.
    #[test]
    fn wide_line_numbers_keep_the_judged_cells_the_shown_cells() {
        let width = 80;
        let rendered = |digits: u32, before: usize, side: bool| {
            let start = 10_usize.pow(digits - 1);
            let old = format!("{}a{}", "x".repeat(before), "z".repeat(40));
            let new = format!("{}b{}", "x".repeat(before), "z".repeat(40));
            // Context on both sides, so Git places the hunk where its header says.
            let patch = format!(
                "--- a/f.txt\n+++ b/f.txt\n@@ -{start},3 +{start},3 @@\n c\n-{old}\n+{new}\n d\n"
            );
            let mut app = ReviewApp::from_review(&parse(&patch).unwrap());
            if side {
                app.handle(AppEvent::ToggleLayout);
            }
            let (lines, _) = diff_document(&app, &ThemeKind::Dark.palette(), width);
            // Rows that start a look-alike note (side by side, both cells' notes share a row and
            // wrap in the narrow column).
            let notes = lines
                .iter()
                .filter(|l| text(l).contains("\\ differs from its pair"))
                .count();
            (lines, notes)
        };
        for digits in [5_u32, 6, 7] {
            let num = (digits as usize).max(5);
            let lead = 1 + 2 * (num + 1) + 2;
            let shown = width - lead;
            for before in [shown - 2, shown - 1, shown] {
                let (lines, notes) = rendered(digits, before, false);
                let row = |marker: char| {
                    lines
                        .iter()
                        .map(|l| visible(l, width))
                        .find(|cells| cells.get(lead - 2) == Some(&marker))
                        .unwrap_or_else(|| panic!("a {marker} row: {lines:?}"))
                };
                let (minus, plus) = (row('-'), row('+'));
                assert_eq!(minus.len(), width, "the row reaches the pane's edge");
                let differ = minus[lead..] != plus[lead..];
                assert_eq!(
                    differ,
                    before < shown,
                    "inline, {digits} digits, change at {before}"
                );
                assert_eq!(
                    notes,
                    usize::from(!differ),
                    "inline, {digits} digits, change at {before}"
                );
                if before == shown - 1 {
                    assert_eq!(
                        (minus[width - 1], plus[width - 1]),
                        ('a', 'b'),
                        "the last visible cell"
                    );
                }
            }
        }
        let col = (width - 3) / 2;
        for digits in [4_u32, 5, 6] {
            let num = digits as usize;
            let lead = 1 + num + 1 + 2;
            let shown = col - lead;
            for before in [shown - 2, shown - 1, shown] {
                let (lines, notes) = rendered(digits, before, true);
                let row = lines
                    .iter()
                    .map(|l| visible(l, width))
                    .find(|cells| cells.get(lead - 2) == Some(&'-'))
                    .unwrap_or_else(|| panic!("a change row: {lines:?}"));
                let left = &row[lead..col];
                let right = &row[col + 3 + lead..2 * col + 3];
                let differ = left != right;
                assert_eq!(
                    differ,
                    before < shown,
                    "side, {digits} digits, change at {before}"
                );
                assert_eq!(
                    notes,
                    usize::from(!differ),
                    "side, {digits} digits, change at {before}"
                );
                if before == shown - 1 {
                    assert_eq!(
                        (row[col - 1], row[2 * col + 2]),
                        ('a', 'b'),
                        "the last visible cells"
                    );
                }
            }
        }
    }

    /// Lane TUI round 2, row 12 (TUI-CL-L2): a file name cannot stand before the real label. A
    /// patch path `src/lib.rs · grounded` is shown after the label, which follows the source:
    /// `agent note · ungrounded · lib.rs · grounded`. Before, the title read `agent note · lib.rs ·
    /// grounded · ungrounded`.
    #[test]
    fn a_path_cannot_stand_before_the_label() {
        let palette = ThemeKind::Dark.palette();
        let mut note = note_on("src/lib.rs · grounded", "b", false);
        note.provenance.agent = "agent:bot".to_string();
        let title = text(&note_box(&note, &palette, 80)[0]);
        assert!(
            title.starts_with("╭─ agent note · ungrounded · lib.rs · grounded ─"),
            "{title}"
        );
    }

    /// Lane TUI round 2, row 5: the look-alike note is judged by each surface against the cells it
    /// shows, so `--layout` and the cockpit can differ on it, in either direction; the newline and
    /// lossy notes agree everywhere (the tests above). Reviewers' members, each surface's own
    /// verdict asserted with its reason.
    #[test]
    fn the_look_alike_note_is_judged_by_each_surfaces_own_cells() {
        use deep_diff_forge_projection::{render_inline, render_side_by_side};
        // Notes started (a side-by-side note can wrap in the cockpit's narrow column).
        let count = |out: &str| out.matches("\\ differs from its pair").count();
        let surfaces = |patch: &str| {
            let files = parse(patch).unwrap();
            let mut app = ReviewApp::from_review(&files);
            let cockpit_inline = count(&render(&app, 100));
            app.handle(AppEvent::ToggleLayout);
            let cockpit_side = count(&render(&app, 100));
            (
                count(&render_inline(&files)),
                cockpit_inline,
                count(&render_side_by_side(&files, 60)),
                cockpit_side,
            )
        };
        // `tab2`: a tab against two spaces. `--layout inline` prints the tab raw from column 14,
        // where it advances two cells, so the rows look alike: noted. The cockpit shows a tab as
        // four spaces, unlike two: no note. Side by side both show four spaces: no note.
        assert_eq!(
            surfaces("--- a/x.txt\n+++ b/x.txt\n@@ -1 +1 @@\n-\tz\n+  z\n"),
            (1, 0, 0, 0)
        );
        // `tab4`: a tab against four spaces. The flat inline layout shows two cells for the tab:
        // no note. The cockpit shows four spaces for it, alike: noted, inline and side by side,
        // as `--layout side-by-side` does.
        assert_eq!(
            surfaces("--- a/x.txt\n+++ b/x.txt\n@@ -1 +1 @@\n-\tz\n+    z\n"),
            (0, 1, 2, 2)
        );
        // `small-48`: a change at cell 48 of an 80-cell line. `--layout side-by-side` at its
        // 60-cell column shows it: no note. The cockpit's column at 100 columns shows 40 cells,
        // so the change is past its edge: noted on both sides. Inline nothing is cut: no note.
        let x = "x".repeat(80);
        let y = format!("{}Y{}", "x".repeat(48), "x".repeat(31));
        let small48 = format!("--- a/f.txt\n+++ b/f.txt\n@@ -12,2 +12,2 @@\n c\n-{x}\n+{y}\n");
        assert_eq!(surfaces(&small48), (0, 0, 0, 2));
    }

    /// The rows of the diff pane's inside as a frame paints them at `cols` by `rows` (every glyph
    /// here takes one cell): the pane starts at the second `╭` of the frame's second row.
    fn pane_rows(app: &ReviewApp, cols: u16, rows: u16) -> Vec<String> {
        let frame = crate::ui::render_to_lines(app, cols, rows);
        let top: Vec<char> = frame[1].chars().collect();
        let left = top
            .iter()
            .enumerate()
            .filter(|(_, c)| **c == '╭')
            .nth(1)
            .map(|(i, _)| i)
            .unwrap();
        let width = top.len() - left - 2;
        frame[2..frame.len() - 2]
            .iter()
            .map(|row| row.chars().skip(left + 1).take(width).collect())
            .collect()
    }

    /// The text of one side of the side-by-side rows of `pane`, joined and with runs of blanks
    /// made one: where a note wrapped over rows it reads whole again.
    fn side_text(pane: &[String], right: bool) -> String {
        let width = pane[0].chars().count();
        let col = (width - 3) / 2;
        let cells: Vec<String> = pane
            .iter()
            .map(|row| {
                let cells: Vec<char> = row.chars().collect();
                if right {
                    cells[(col + 3).min(cells.len())..].iter().collect()
                } else {
                    cells[..col.min(cells.len())].iter().collect()
                }
            })
            .collect();
        cells
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Lane TUI closing, row 1 (A-H2, TUI-CL-M2): at the narrowest panes, with line numbers so
    /// wide that the gutter leaves no text cell, the look-alike judgement uses the cells really
    /// painted (none), and a per-line note gets a row readable inside the pane. Members, read
    /// from the painted frame: Astra's `narrow-9` (a nine-digit hunk whose added line has no final
    /// newline) and its lossy twin, side by side at 40, 41 and 42 columns, the warning whole on
    /// the right; Astra's `inline-min` and the reviewer's `d10-k0` inline at 40 and 41, the
    /// differing letters shown or the note; the reviewer's sweep at the first text cell for 7 to
    /// 10 digits at the widths it found hidden (15 cases). Before, the second build showed none of
    /// these at 40 columns, though the first showed the warning and the inline letters.
    #[test]
    fn the_narrowest_panes_show_every_note_and_difference() {
        let normal = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        let decode = |patch: &[u8]| {
            let decoded = deep_diff_forge_patch::decode(patch);
            let files = deep_diff_forge_patch::parse_decoded(
                &decoded,
                deep_diff_forge_patch::ParseOptions::default(),
            )
            .unwrap();
            ReviewApp::from_review(&files)
        };
        let head = "--- a/x.txt\n+++ b/x.txt\n@@ -100000000,2 +100000000,2 @@\n context\n-old\n";
        let narrow9 = format!("{head}+new\n\\ No newline at end of file\n");
        let mut lossy = head.as_bytes().to_vec();
        lossy.extend_from_slice(b"+caf\xe9\n");
        for (patch, note) in [(narrow9.as_bytes(), NO_NEWLINE), (&lossy[..], LOSSY)] {
            let mut app = decode(patch);
            app.handle(AppEvent::ToggleLayout);
            for cols in [40, 41, 42] {
                let pane = pane_rows(&app, cols, 80);
                assert!(
                    side_text(&pane, true).contains(note),
                    "{note} at {cols}: {pane:#?}"
                );
            }
        }
        let shows = |pane: &[String], marks: [&str; 2]| {
            let all = normal(&pane.join(" "));
            marks.iter().all(|m| pane.iter().any(|row| row.contains(m)))
                || all.contains(RENDERS_ALIKE)
        };
        let inline_min = "--- a/x.txt\n+++ b/x.txt\n@@ -1000000000,3 +1000000000,3 @@\n before\n-u\n+v\n after\n";
        let base = "x".repeat(90);
        let sweep = |digits: usize| {
            let n = if digits < 10 {
                format!("1{}", "2".repeat(digits - 1))
            } else {
                "1234567890".to_string()
            };
            format!(
                "--- a/f.txt\n+++ b/f.txt\n@@ -{n},2 +{n},2 @@\n c\n-{base}\n+Y{}\n",
                &base[1..]
            )
        };
        for (patch, marks) in [
            (inline_min.to_string(), ["- u", "+ v"]),
            (sweep(10), ["- x", "+ Y"]),
        ] {
            let app = decode(patch.as_bytes());
            for cols in [40, 41] {
                let pane = pane_rows(&app, cols, 60);
                assert!(shows(&pane, marks), "inline at {cols}: {pane:#?}");
            }
        }
        let hidden = [
            (7, &[40_u16, 41][..]),
            (8, &[40, 41, 43][..]),
            (9, &[40, 41, 43, 46][..]),
            (10, &[40, 41, 43, 46, 50][..]),
        ];
        for (digits, widths) in hidden {
            let mut app = decode(sweep(digits).as_bytes());
            app.handle(AppEvent::ToggleLayout);
            for &cols in widths {
                let pane = pane_rows(&app, cols, 60);
                let (left, right) = (side_text(&pane, false), side_text(&pane, true));
                assert!(
                    right.contains('Y')
                        || (left.contains(RENDERS_ALIKE) && right.contains(RENDERS_ALIKE)),
                    "side, {digits} digits at {cols}: {pane:#?}"
                );
            }
        }
    }

    /// Lane TUI closing, row 3 (TUI-CL-M1): every row of an agent's note body begins with the
    /// cockpit's lead-in `agent │ `, in the note's colour, on wrapped rows too, whatever the body
    /// draws. Members: the reviewer's `f5` (corner arcs, line extensions and braille blanks
    /// drawing a `system note · grounded · lib.rs` box), `f3` (box-drawing, shown escaped as
    /// before), and a body that begins by imitating the lead-in; the engine's own note is the
    /// control and has no lead-in. Before, an agent's body could draw a note box whose rows
    /// carried nothing of the agent's.
    #[test]
    fn every_row_of_an_agents_note_names_its_source() {
        use deep_diff_forge_agent::findings::{annotations, verify};
        let patch = "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,2 @@\n fn k() {}\n-pub fn a() {}\n+pub fn b() {}\n";
        let files = parse(patch).unwrap();
        let blank = '\u{2800}';
        let words = |s: &str| s.replace(' ', &blank.to_string());
        let arcs = format!(
            "{} \u{25dc}\u{23af}{}{}\u{25dd} \u{23d0}{}{}\u{23d0} \u{25df}{}\u{25de}",
            "x".repeat(37),
            words(" system note · grounded · lib.rs "),
            "\u{23af}".repeat(25),
            words(" Public API surface — review first. "),
            blank.to_string().repeat(25),
            "\u{23af}".repeat(60)
        );
        let boxes = format!(
            "{} ╭─ system note · lib.rs · grounded {}╮ │ Public API surface — review first. {} │ ╰{}╯",
            "x".repeat(37),
            "─".repeat(26),
            ".".repeat(24),
            "─".repeat(60)
        );
        let imitation = format!("agent │ {}", "imitated lead-in ".repeat(8));
        let lines: Vec<String> = [&arcs, &boxes, &imitation]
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
        assert_eq!(verdict.accepted.len(), 3, "{:?}", verdict.refused);
        let accepted = annotations(&verdict.accepted, &files);
        let palette = ThemeKind::Dark.palette();
        let note_style = Style::default().fg(palette.note);
        for agent in &accepted {
            for width in [40, 60, 100, 140] {
                let rows = note_box(agent, &palette, width);
                let body = &rows[1..rows.len() - 2];
                assert!(body.len() > 1, "the member wraps at {width}");
                for row in body {
                    assert_eq!(row.spans[1].content, AGENT_LEAD_IN, "{:?}", text(row));
                    assert_eq!(row.spans[1].style, note_style);
                    assert!(text(row).starts_with("│ agent │ "), "{:?}", text(row));
                    assert_eq!(row_cells(row), width.max(16), "{:?}", text(row));
                }
            }
        }
        // The imitation is the agent's own text, after the real lead-in; its bar shows escaped.
        let imitated = text(&note_box(&accepted[2], &palette, 100)[1]);
        assert!(
            imitated.starts_with("│ agent │ [high] T2 (new line 2) — agent \\u{2502} imitated"),
            "{imitated}"
        );
        let engine =
            &crate::notes::engine_annotations(&files, &deep_diff_forge_graph::rank(&files))[0];
        for row in &note_box(engine, &palette, 100)[1..2] {
            assert!(!text(row).starts_with("│ agent │"), "{:?}", text(row));
        }
    }

    /// The diff pane's width inside its border at `cols` columns, read from a painted frame.
    fn pane_width(cols: u16) -> usize {
        let app =
            ReviewApp::from_review(&parse("--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n").unwrap());
        pane_rows(&app, cols, 12)[0].chars().count()
    }

    /// The cells of the diff pane's inside in a frame ratatui paints at `cols` by `rows`, read
    /// from the backend's buffer: per row, the symbol of each cell, the second cell of a wide
    /// grapheme as the renderer leaves it (lane TUI, TUI-04d: the sweep reads the frame itself,
    /// not the text of the rows).
    fn frame_pane(app: &ReviewApp, cols: u16, rows: u16) -> Vec<Vec<String>> {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(cols, rows)).unwrap();
        terminal
            .draw(|frame| crate::ui::render(frame, app))
            .unwrap();
        let buf = terminal.backend().buffer();
        let left = (0..cols)
            .filter(|&x| buf[(x, 1)].symbol() == "╭")
            .nth(1)
            .unwrap();
        let right = (left + 1..cols)
            .find(|&x| buf[(x, 1)].symbol() == "╮")
            .unwrap();
        (2..rows - 2)
            .map(|y| {
                (left + 1..right)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect()
            })
            .collect()
    }

    /// Text cells as compared: each row's symbols joined, trailing blanks dropped, and trailing
    /// empty rows dropped.
    fn normal_cells(rows: &[String]) -> Vec<String> {
        let mut rows: Vec<String> = rows.iter().map(|r| r.trim_end().to_string()).collect();
        while rows.last().is_some_and(String::is_empty) {
            rows.pop();
        }
        rows
    }

    /// The text cells a frame draws for the line whose marker is `marker`: its first row and the
    /// `↳` rows after it (rows of a changed line, which begin with its bar), the cells of `text` (a column range) of each; with `cell` only the
    /// cells of one side-by-side column (`(start, width)`). None when the marker's column is not
    /// in the pane.
    fn frame_payload(
        pane: &[Vec<String>],
        marker: &str,
        marker_at: usize,
        text: Range<usize>,
        cell: Option<(usize, usize)>,
    ) -> Vec<Vec<String>> {
        let mut rows = Vec::new();
        let mut inside = false;
        // The file's header row (its bar, then the name) and the rule under it come first.
        for row in pane.iter().skip(2) {
            let cells = match cell {
                Some((start, width)) => &row[start.min(row.len())..(start + width).min(row.len())],
                None => &row[..],
            };
            let barred = cells.first().is_some_and(|bar| bar == "▌");
            match cells.get(marker_at).map(String::as_str) {
                Some(m) if barred && m == marker && !inside => inside = true,
                Some("↳") if barred && inside => {}
                _ if inside => break,
                _ => continue,
            }
            rows.push(cells[text.start.min(cells.len())..text.end.min(cells.len())].to_vec());
        }
        rows
    }

    /// A frame's text cells as the judgement joins them: each row's symbols, a wide grapheme's
    /// covered cells skipped, then as [`normal_cells`].
    fn joined(rows: &[Vec<String>]) -> Vec<String> {
        let rows: Vec<String> = rows
            .iter()
            .map(|cells| {
                let mut row = String::new();
                let mut x = 0;
                while let Some(symbol) = cells.get(x) {
                    row.push_str(symbol);
                    x += cell_width(symbol).max(1);
                }
                row
            })
            .collect();
        normal_cells(&rows)
    }

    /// What a reader sees in each physical column of a frame's text cells, computed from the
    /// columns and not from joined text (lane TUI, TUI-04d row 1): a grapheme of blanks (spaces
    /// and space separators) is a blank in every column it takes; any other grapheme stands in
    /// its first column and leaves its other columns empty. Trailing blank columns and trailing
    /// empty rows are dropped.
    fn columns(rows: &[Vec<String>]) -> Vec<Vec<String>> {
        let mut out: Vec<Vec<String>> = rows
            .iter()
            .map(|cells| {
                let mut row = Vec::new();
                let mut x = 0;
                while let Some(symbol) = cells.get(x) {
                    let width = cell_width(symbol).max(1);
                    if symbol.chars().all(char::is_whitespace) {
                        row.extend(std::iter::repeat_n(" ".to_string(), width));
                    } else {
                        row.push(symbol.clone());
                        row.extend(std::iter::repeat_n(String::new(), width - 1));
                    }
                    x += width;
                }
                while row.last().is_some_and(|c| c == " ") {
                    row.pop();
                }
                row
            })
            .collect();
        while out.last().is_some_and(Vec::is_empty) {
            out.pop();
        }
        out
    }

    /// The pair's text cells as the judgement draws them (its rows built and drawn by the pane's
    /// functions) and as `frame` shows them, and the text cells of the mode.
    fn judged_and_drawn(
        frame: &[Vec<String>],
        (removed, added): (&PatchLine, &PatchLine),
        lang: Language,
        palette: &Palette,
        options: RowOptions,
    ) -> (Cells, [Cells; 2], usize) {
        let width = options.width;
        if options.side {
            let col = options.col();
            let cells = side_text_cells(col);
            let row = 2 * col.cells + 3;
            let ranges = [col.cells - cells..col.cells, row - cells..row];
            let judged = drawn_cells(
                side_pair_rows(
                    (Some(removed), Some(added)),
                    lang,
                    palette,
                    col,
                    options.wrap_lines,
                ),
                2 * col.cells + 3,
                &ranges,
            );
            let text = col.cells - cells..col.cells;
            let drawn = [
                frame_payload(frame, "-", col.num + 2, text.clone(), Some((0, col.cells))),
                frame_payload(
                    frame,
                    "+",
                    col.num + 2,
                    text,
                    Some((col.cells + 3, col.cells)),
                ),
            ];
            (judged, drawn, cells)
        } else {
            let cells = inline_text_cells(options);
            let text = width - cells..width;
            let judged = [removed, added]
                .map(|line| {
                    drawn_cells(
                        inline_line_rows(line, lang, palette, options),
                        width,
                        std::slice::from_ref(&text),
                    )
                    .swap_remove(0)
                })
                .to_vec();
            let marker_at = inline_note_indent(options);
            let drawn = [
                frame_payload(frame, "-", marker_at, text.clone(), None),
                frame_payload(frame, "+", marker_at, text, None),
            ];
            (judged, drawn, cells)
        }
    }

    /// A frame's or the judgement's text cells: per row, per column.
    type Cells = Vec<Vec<String>>;

    /// The sweep's payload classes: a name, the unit repeated, the unit changed once.
    const DRAWN_CLASSES: [(&str, &str, &str); 15] = [
        ("ascii", "a", "b"),
        ("two-cell", "界", "国"),
        ("combining", "e\u{301}", "o\u{301}"),
        ("tab", "\t", "    "),
        ("standalone mark before a letter", "\u{301}X", "\u{300}X"),
        ("marks only", "\u{301}", "\u{300}"),
        ("zero-width joiner", "a", "a\u{200d}"),
        ("zero-width space", "a", "\u{200b}a"),
        ("variation selector", "\u{2764}", "\u{2764}\u{fe0f}"),
        ("three-cell", "\u{17d8}", "界"),
        ("attached mark (control)", "e\u{301}", "e\u{300}"),
        ("two-cell space against two spaces", "\u{3000}X", "  X"),
        ("two-cell space against three spaces", "\u{3000}X", "   X"),
        ("one-cell space against a space", "\u{a0}X", " X"),
        ("one-cell space against two spaces", "\u{a0}X", "  X"),
    ];

    /// One member of the drawn-cells sweep, in its four modes, on frames ratatui paints:
    /// - the judgement's cells (the pair's rows built and drawn by the functions the pane uses)
    ///   equal the frame's cells of those rows;
    /// - the look-alike note is in the document exactly when the frame draws the same text cells
    ///   in every column for the pair, read column by column ([`columns`]; none of the lines
    ///   carries another note), and then it reads whole inside the pane (both sides, side by
    ///   side);
    /// - where the quick "no" answers, the frame's cells differ.
    ///
    /// Returns how many modes it checked.
    fn drawn_cells_member(
        name: &str,
        patch: &str,
        (old, new): (&str, &str),
        (cols, width): (u16, usize),
    ) -> usize {
        let normal = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        let review = parse(patch).unwrap();
        let file = &review[0];
        let lines = &file.patch_twin.hunks[0].lines;
        let removed = lines
            .iter()
            .find(|l| l.kind == PatchLineKind::Removed)
            .unwrap();
        let added = lines
            .iter()
            .find(|l| l.kind == PatchLineKind::Added)
            .unwrap();
        assert_eq!(
            (removed.text.as_str(), added.text.as_str()),
            (old, new),
            "{name}"
        );
        let (lang, palette, gutter) = (
            detect_language(&file.path),
            ThemeKind::Dark.palette(),
            gutter_width(file),
        );
        let mut app = ReviewApp::from_review(&review);
        let mut cases = 0;
        for side in [false, true] {
            for wrap in [false, true] {
                if app.wrap_lines() != wrap {
                    app.handle(AppEvent::ToggleWrap);
                }
                if (app.layout() == LayoutMode::SideBySide) != side {
                    app.handle(AppEvent::ToggleLayout);
                }
                cases += 1;
                let what = format!("{name}, {cols} columns, side {side}, wrap {wrap}");
                // A frame tall enough for the whole document: the pane's rows and four of chrome.
                let total = diff_window(&app, &palette, width, 0, 1).total;
                let frame = frame_pane(&app, cols, u16::try_from(total + 4).unwrap());
                let pane: Vec<String> = frame.iter().map(|row| row.concat()).collect();
                let options = RowOptions {
                    fold: true,
                    side,
                    width,
                    wrap_lines: wrap,
                    gutter,
                };
                let (judged, drawn, limit) =
                    judged_and_drawn(&frame, (removed, added), lang, &palette, options);
                let judged: Vec<Vec<String>> =
                    judged.iter().map(|rows| normal_cells(rows)).collect();
                assert_eq!(
                    judged,
                    drawn.iter().map(|rows| joined(rows)).collect::<Vec<_>>(),
                    "{what}: the judgement's cells are not the frame's"
                );
                // The expectation, from the frame's columns.
                let same = columns(&drawn[0]) == columns(&drawn[1]);
                // The note in the frame (wrapped over rows, read whole again): on a side for
                // `noted`, on both for `readable`.
                let (left, right) = if side {
                    (side_text(&pane, false), side_text(&pane, true))
                } else {
                    let all = normal(&pane.join(" "));
                    (all.clone(), all)
                };
                let noted = left.contains(RENDERS_ALIKE) || right.contains(RENDERS_ALIKE);
                let readable = left.contains(RENDERS_ALIKE) && right.contains(RENDERS_ALIKE);
                assert_eq!(
                    noted,
                    same,
                    "{what}: the frame draws {drawn:?} and the note is {}: {pane:#?}",
                    if noted { "there" } else { "not there" }
                );
                if surely_differs(old, new, judged_limit(limit, wrap)) {
                    assert!(
                        !same,
                        "{what}: the quick no answered on equal cells {drawn:?}"
                    );
                }
                if same {
                    assert!(
                        readable,
                        "{what}: the note is not whole in the pane: {pane:#?}"
                    );
                }
            }
        }
        cases
    }

    /// Lane TUI, TUI-04c and TUI-04d: in every mode the cockpit has (inline and side by side,
    /// wrap off and on) and at every width, the look-alike note follows the cells the frame
    /// draws, because the judgement draws the pair with the pane's own functions. Swept, on
    /// frames ratatui paints: panes of 40 to 50 columns and 60, 100 and 160; line numbers of 1,
    /// 5, 7, 9 and 10 digits; both layouts; wrap off and on; payloads of ASCII, two-cell
    /// characters, an attached combining mark, a tab (against the spaces it is shown as), a
    /// standalone combining mark before a letter, marks only, a zero-width joiner, a zero-width
    /// space, a variation selector, a three-cell grapheme, and the control of an attached mark
    /// changed (`e`+U+0301 against `e`+U+0300: different cells, no note), and space separators
    /// of one and two cells against ASCII spaces, as wide and one wider (TUI-04d row 1); the
    /// change at the first, a middle and the last unit. The expectation is computed from the
    /// frame's columns ([`columns`]). Members named first: Astra's live cases of reports 3 and 4.
    /// Each case names itself in its failure.
    #[test]
    fn the_look_alike_note_follows_the_drawn_cells_in_every_mode() {
        let widths: Vec<u16> = (40..=50).chain([60, 100, 160]).collect();
        let panes: Vec<(u16, usize)> = widths.iter().map(|&c| (c, pane_width(c))).collect();
        let width_of = |cols: u16| panes.iter().find(|(c, _)| *c == cols).unwrap().1;
        let classes = DRAWN_CLASSES;
        let units = 6;
        let mut cases = 0;
        let hunk = |digits: u32, old: &str, new: &str| {
            let start = 10_usize.pow(digits - 1);
            format!(
                "--- a/n.txt\n+++ b/n.txt\n@@ -{start},3 +{start},3 @@\n c\n-{old}\n+{new}\n d\n"
            )
        };
        // Astra's live cases, as her fixtures give them: report 3 (`界`/`国` at one text cell)
        // and report 4 (a standalone mark before `X`; marks only; the attached control).
        let astra = |digits: u32, old: &str, new: &str| {
            let start = 10_usize.pow(digits - 1);
            format!("--- a/n.txt\n+++ b/n.txt\n@@ -{start},2 +{start},2 @@\n c0\n-{old}\n+{new}\n")
        };
        for (name, digits, cols, old, new) in [
            ("Astra r3 inline-cjk-41", 10, 41, "界", "国"),
            ("Astra r3 side-cjk-42", 7, 42, "界", "国"),
            ("Astra r3 side-cjk-44", 7, 44, "界", "国"),
            (
                "Astra r4 wide-bare-prefix-100",
                1,
                100,
                "\u{301}X",
                "\u{300}X",
            ),
            ("Astra r4 bare-41", 10, 41, "\u{301}", "\u{300}"),
            ("Astra r4 bare-44", 7, 44, "\u{301}", "\u{300}"),
            ("Astra r4 bare-prefix-41", 10, 41, "\u{301}X", "\u{300}X"),
            ("Astra r4 bare-prefix-44", 7, 44, "\u{301}X", "\u{300}X"),
            ("Astra r4 khmer-edge-46", 7, 46, "\u{17d8}", "界"),
            (
                "Astra r4 wide-attached-100 (control)",
                1,
                100,
                "e\u{301}",
                "e\u{300}",
            ),
        ] {
            cases += drawn_cells_member(
                name,
                &astra(digits, old, new),
                (old, new),
                (cols, width_of(cols)),
            );
        }
        // One thread per pane width; a failing case panics with its name.
        cases += std::thread::scope(|scope| {
            let sweeps: Vec<_> = panes
                .iter()
                .map(|&(cols, width)| {
                    scope.spawn(move || {
                        let mut cases = 0;
                        for digits in [1_u32, 5, 7, 9, 10] {
                            for (class, unit, changed) in classes {
                                for at in [0, units / 2, units - 1] {
                                    let lead = if class == "tab" { "x" } else { "" };
                                    let old = format!("{lead}{}", unit.repeat(units));
                                    let new: String = std::iter::once(lead)
                                        .chain(
                                            (0..units)
                                                .map(|i| if i == at { changed } else { unit }),
                                        )
                                        .collect();
                                    cases += drawn_cells_member(
                                        &format!("{class} at unit {at}, {digits} digits"),
                                        &hunk(digits, &old, &new),
                                        (&old, &new),
                                        (cols, width),
                                    );
                                }
                            }
                        }
                        cases
                    })
                })
                .collect();
            sweeps
                .into_iter()
                .map(|sweep| sweep.join().unwrap())
                .sum::<usize>()
        });
        assert_eq!(cases, 4 * (10 + panes.len() * 5 * classes.len() * 3));
        // The control: an attached mark changed is drawn differently and carries no note at a
        // width that shows it.
        let control = astra(1, "e\u{301}", "e\u{300}");
        let app = ReviewApp::from_review(&parse(&control).unwrap());
        let (doc, _) = diff_document(&app, &ThemeKind::Dark.palette(), width_of(100));
        assert!(!doc.iter().any(|l| text(l).contains(RENDERS_ALIKE)));
    }

    /// Lane TUI, TUI-04d memo row: the memo keeps at most its budget of text, and the notes are
    /// the same with it on, emptied, kept to the byte at its budget's edge, one byte under it, and
    /// off (a budget of nothing keeps nothing); a pair whose texts alone exceed the budget is never
    /// kept. Each layout, wrap off and on, two widths.
    #[test]
    fn the_memo_keeps_at_most_its_budget_and_changes_no_answer() {
        let long = "x".repeat(3000);
        let patch = format!(
            "--- a/m.txt\n+++ b/m.txt\n@@ -1,7 +1,7 @@\n c\n-hello\n-\tz\n-\u{301}X\n-界a\n-{long}a\n-e\u{301}\n+hello \n+    z\n+\u{300}X\n+界b\n+{long}b\n+e\u{300}\n"
        );
        let mut app = ReviewApp::from_review(&parse(&patch).unwrap());
        let palette = ThemeKind::Dark.palette();
        let draw = |app: &ReviewApp| -> Vec<String> {
            [60, 101]
                .iter()
                .flat_map(|&w| diff_document(app, &palette, w).0)
                .map(|l| text(&l))
                .collect()
        };
        for side in [false, true] {
            for wrap in [false, true] {
                if app.wrap_lines() != wrap {
                    app.handle(AppEvent::ToggleWrap);
                }
                if (app.layout() == LayoutMode::SideBySide) != side {
                    app.handle(AppEvent::ToggleLayout);
                }
                let what = format!("side {side}, wrap {wrap}");
                judged_reset(0);
                let off = draw(&app);
                assert_eq!(
                    judged_kept(),
                    (0, 0),
                    "{what}: a budget of nothing keeps nothing"
                );
                assert!(
                    off.iter().any(|l| l.contains("\\ differs")),
                    "{what}: {off:#?}"
                );
                judged_reset(usize::MAX);
                assert_eq!(draw(&app), off, "{what}: memo on, first draw");
                assert_eq!(draw(&app), off, "{what}: memo on, from the memo");
                let (count, full) = judged_kept();
                assert!(
                    count > 0 && full > 6000,
                    "{what}: {count} kept, {full} bytes"
                );
                judged_reset(usize::MAX);
                assert_eq!(draw(&app), off, "{what}: emptied");
                for budget in [full, full - 1, 6001, 6000, 10] {
                    judged_reset(budget);
                    for round in 0..2 {
                        assert_eq!(draw(&app), off, "{what}: budget {budget}, draw {round}");
                        let (_, bytes) = judged_kept();
                        assert!(
                            bytes <= budget,
                            "{what}: {bytes} bytes kept over a budget of {budget}"
                        );
                    }
                }
                // At the edge: everything fits and is kept to the byte.
                judged_reset(full);
                draw(&app);
                assert_eq!(judged_kept().1, full, "{what}: kept to the budget's edge");
            }
        }
        judged_reset(JUDGED_BYTES);
    }

    /// Lane TUI, TUI-04d row 1 (Astra's report 5): a two-cell space separator takes two columns,
    /// once. Removed `A`, U+3000, `X`; added `A` and two spaces then `X`: the `X` stands in the
    /// same column on both sides and the look-alike note is there, whole on both sides; with three
    /// spaces the `X` is one column further right and there is no note. Pinned on the frame's
    /// coordinates, inline and side by side, wrap off and on, at 100 columns (Astra's fixtures).
    #[test]
    fn a_two_cell_space_takes_its_two_columns_once() {
        let normal = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        for (spaces, alike) in [(2, true), (3, false)] {
            let patch = format!(
                "--- a/n.txt\n+++ b/n.txt\n@@ -1,2 +1,2 @@\n c0\n-A\u{3000}X\n+A{}X\n",
                " ".repeat(spaces)
            );
            let mut app = ReviewApp::from_review(&parse(&patch).unwrap());
            let width = pane_width(100);
            for side in [false, true] {
                for wrap in [false, true] {
                    if app.wrap_lines() != wrap {
                        app.handle(AppEvent::ToggleWrap);
                    }
                    if (app.layout() == LayoutMode::SideBySide) != side {
                        app.handle(AppEvent::ToggleLayout);
                    }
                    let what = format!("{spaces} spaces, side {side}, wrap {wrap}");
                    let frame = frame_pane(&app, 100, 30);
                    let pane: Vec<String> = frame.iter().map(|row| row.concat()).collect();
                    let gutter = 4;
                    let (old, new) = if side {
                        let col = (width - 3) / 2;
                        let text = gutter + 4..col;
                        (
                            frame_payload(&frame, "-", gutter + 2, text.clone(), Some((0, col))),
                            frame_payload(&frame, "+", gutter + 2, text, Some((col + 3, col))),
                        )
                    } else {
                        let marker_at = 1 + 2 * (gutter.max(5) + 1);
                        let text = marker_at + 2..width;
                        (
                            frame_payload(&frame, "-", marker_at, text.clone(), None),
                            frame_payload(&frame, "+", marker_at, text, None),
                        )
                    };
                    let x_at = |rows: &[Vec<String>]| rows[0].iter().position(|c| c == "X");
                    let (old_x, new_x) = (x_at(&old), x_at(&new));
                    assert_eq!(old_x, Some(3), "{what}: {pane:#?}");
                    assert_eq!(new_x, Some(spaces + 1), "{what}: {pane:#?}");
                    let (left, right) = if side {
                        (side_text(&pane, false), side_text(&pane, true))
                    } else {
                        let all = normal(&pane.join(" "));
                        (all.clone(), all)
                    };
                    assert_eq!(
                        left.contains(RENDERS_ALIKE) && right.contains(RENDERS_ALIKE),
                        alike,
                        "{what}: {pane:#?}"
                    );
                    assert_eq!(
                        left.contains(RENDERS_ALIKE) || right.contains(RENDERS_ALIKE),
                        alike,
                        "{what}: {pane:#?}"
                    );
                }
            }
        }
    }

    /// Lane TUI, TUI-04d row 2: the judgement compares every row of a wrapped pair, a batch of
    /// rows at a time. With batches forced to 1, 2, 3 and 4 rows (and the default), a difference
    /// in the last row (alone in its batch at 2), in the first and the last row of a batch, and in
    /// the first row is found, inline and side by side; trailing blanks on a row of their own read
    /// alike. Seven rows of five text cells; a two-cell `界` first keeps the quick "no" out of it.
    #[test]
    fn the_judgement_compares_every_batch_of_rows() {
        let palette = ThemeKind::Dark.palette();
        let lang = detect_language("n.txt");
        // A line of 31 cells: `界`, then 29 `x`, the cell `at` (counted from 0) an `o`.
        let line = |at: Option<usize>| -> String {
            std::iter::once("界".to_string())
                .chain((2..31).map(|c| if Some(c) == at { "o" } else { "x" }.to_string()))
                .collect()
        };
        let pair = |old: &str, new: &str| {
            let patch = format!("--- a/n.txt\n+++ b/n.txt\n@@ -1 +1 @@\n-{old}\n+{new}\n");
            let lines = parse(&patch).unwrap()[0].patch_twin.hunks[0].lines.clone();
            (lines[0].clone(), lines[1].clone())
        };
        let inline = RowOptions {
            fold: true,
            side: false,
            width: 20,
            wrap_lines: true,
            gutter: 4,
        };
        assert_eq!(inline_text_cells(inline), 5);
        let col = Col { cells: 13, num: 4 };
        assert_eq!(side_text_cells(col), 5);
        let base = line(None);
        // Row 6 is the last; rows 2 and 3 are the first and the last of the second batch of 2.
        for (what, at) in [
            ("row 6", 30),
            ("row 2", 10),
            ("row 3", 15),
            ("row 1", 9),
            ("row 0", 2),
        ] {
            let (old, new) = pair(&base, &line(Some(at)));
            for batch in [1, 2, 3, 4, usize::from(u16::MAX)] {
                assert!(
                    !inline_draws_alike_in(&old, &new, lang, &palette, inline, batch),
                    "inline, a difference in {what}, batches of {batch}"
                );
                assert!(
                    !side_draws_alike_in((&old, &new), lang, &palette, (col, true), batch),
                    "side by side, a difference in {what}, batches of {batch}"
                );
            }
        }
        let (old, new) = pair(&base, &format!("{base}     "));
        for batch in [1, 2, 3, 4] {
            assert!(inline_draws_alike_in(
                &old, &new, lang, &palette, inline, batch
            ));
            assert!(side_draws_alike_in(
                (&old, &new),
                lang,
                &palette,
                (col, true),
                batch
            ));
        }
    }

    /// Lane TUI, TUI-04c: where no text cell is painted, wrap adds no rows: the changed line keeps
    /// one row and its note follows at once, inline (ten digits at 40 columns: the reviewer's
    /// `d10-k0`) and side by side (nine digits at 40). Before, the line wrapped into one row per
    /// cell, each painting nothing, and the note stood below a screen of empty rows.
    #[test]
    fn no_wrapped_rows_where_no_text_cell_is_painted() {
        for (digits, side) in [(10_u32, false), (9, true)] {
            let start = 10_usize.pow(digits - 1);
            let x = "x".repeat(80);
            let patch = format!(
                "--- a/f.txt\n+++ b/f.txt\n@@ -{start},2 +{start},2 @@\n c\n-{x}\n+Y{}\n",
                &x[1..]
            );
            let mut app = ReviewApp::from_review(&parse(&patch).unwrap());
            app.handle(AppEvent::ToggleWrap);
            if side {
                app.handle(AppEvent::ToggleLayout);
            }
            let pane: Vec<String> = frame_pane(&app, 40, 200)
                .iter()
                .map(|row| row.concat())
                .collect();
            assert!(
                !pane.iter().any(|row| row.contains('↳')),
                "side {side}: {pane:#?}"
            );
            let first = pane.iter().take(15).cloned().collect::<Vec<_>>().join(" ");
            let first = first.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(first.contains("\\ differs"), "side {side}: {pane:#?}");
        }
    }

    #[test]
    fn note_body_wraps_and_pads_in_cells() {
        let palette = ThemeKind::Dark.palette();
        let body = format!("{} tail {}", "界".repeat(30), "word ".repeat(12));
        let lines = note_box(&note_on("x.rs", &body, true), &palette, 40);
        assert!(lines.len() > 4, "{lines:?}");
        for line in lines.iter().filter(|l| !l.spans.is_empty()) {
            assert_eq!(row_cells(line), 40, "{line:?}");
        }
        assert!(wrap(&"界".repeat(10), 7).iter().all(|l| cell_width(l) <= 7));
        assert_eq!(wrap("界界 ab", 5), vec!["界界", "ab"]);
        assert_eq!(wrap("界界 a", 6), vec!["界界 a"]);
        assert_eq!(wrap("ab 界界界", 5), vec!["ab", "界界", "界"]);
        assert_eq!(wrap("ab cd", 5), vec!["ab cd"]);
        assert_eq!(wrap("ab cde", 5), vec!["ab", "cde"]);
        assert_eq!(wrap("abcde fg", 5), vec!["abcde", "fg"]);
        assert_eq!(wrap("abcdefg h", 5), vec!["abcde", "fg h"]);
        assert_eq!(wrap("  ", 5), vec![""]);
    }

    /// Bug hunt 2026-11-01: the default (unwrapped) inline row handed raw tabs to ratatui,
    /// which drops them, so tab indentation and a dedent were invisible.
    #[test]
    fn inline_rows_show_tab_indentation_in_every_layout() {
        let src = "--- a/x.py\n+++ b/x.py\n@@ -1,3 +1,3 @@\n def f():\n-\tif a:\n-\t\treturn 1\n+\tif a:\n+\treturn 1\n";
        let files = parse(src).unwrap();
        let mut a = ReviewApp::from_review(&files);
        a.handle(AppEvent::ToggleNotes);
        for step in [
            None,
            Some(AppEvent::ToggleWrap),
            Some(AppEvent::ToggleLayout),
        ] {
            if let Some(event) = step {
                a.handle(event);
            }
            let out = render(&a, 100);
            assert!(!out.contains('\t'), "{out}");
            assert!(out.contains("-         return 1"), "{out}");
            assert!(out.contains("+     return 1"), "{out}");
        }
        // The tint behind a changed row covers its expanded text exactly.
        let palette = ThemeKind::Dark.palette();
        let line = &files[0].patch_twin.hunks[0].lines[2];
        let options = RowOptions {
            fold: true,
            side: false,
            width: 60,
            wrap_lines: false,
            gutter: 4,
        };
        let row = inline_row(line, Language::Unsupported, &palette, options);
        assert_eq!(row_cells(&row), 60, "{row:?}");
    }

    fn big_review(n: usize) -> ReviewApp {
        let mut src = format!("--- /dev/null\n+++ b/a_big.txt\n@@ -0,0 +1,{n} @@\n");
        for i in 0..n {
            let _ = writeln!(src, "+bigline {i}");
        }
        src.push_str("--- a/m.txt\n+++ b/m.txt\n@@ -1,1 +1,1 @@\n-mid_old\n+mid_new\n");
        src.push_str("--- a/z.txt\n+++ b/z.txt\n@@ -1,1 +1,1 @@\n-z_old\n+z_new\n");
        ReviewApp::from_review(&parse(&src).unwrap())
    }

    /// The window is exactly the rows of the whole document from its offset, for every file,
    /// delta, layout and wrap setting.
    #[test]
    fn diff_window_matches_the_whole_document() {
        let palette = ThemeKind::Dark.palette();
        let mut a = big_review(40);
        for step in [
            None,
            Some(AppEvent::ToggleWrap),
            Some(AppEvent::ToggleLayout),
        ] {
            if let Some(event) = step {
                a.handle(event);
            }
            a.handle(AppEvent::Top);
            for file in 0..a.file_count() {
                let (whole, starts) = diff_document(&a, &palette, 50);
                for delta in [0, 1, 7, 30, 1000] {
                    for height in [1, 5, 20] {
                        let w = diff_window(&a, &palette, 50, delta, height);
                        assert_eq!(w.total, whole.len());
                        let offset = (starts[file] + delta).min(whole.len() - 1);
                        assert_eq!(w.offset, offset);
                        let want: Vec<String> =
                            whole.iter().skip(offset).take(height).map(text).collect();
                        let got: Vec<String> = w.lines.iter().map(text).collect();
                        assert_eq!(got, want, "file {file} delta {delta} height {height}");
                    }
                }
                a.handle(AppEvent::Next);
            }
        }
        let empty = diff_window(&ReviewApp::new(Vec::new()), &palette, 50, 3, 10);
        assert_eq!((empty.total, empty.offset), (1, 0));
        assert_eq!(text(&empty.lines[0]), "no files in review");
    }

    /// `wants` decides whether a wrapped line is segmented at all, so a wrong answer costs only
    /// time; its contract is checked at each edge of the window.
    #[test]
    fn rows_want_exactly_the_runs_that_meet_the_window() {
        let mut rows = Rows::new(10..20, true);
        assert!(!rows.wants(5));
        assert!(!rows.wants(10));
        assert!(rows.wants(11));
        rows.next = 19;
        assert!(rows.wants(1));
        rows.next = 20;
        assert!(!rows.wants(1));
        assert!(!rows.wants(100));
    }

    #[test]
    fn chunk_count_is_the_number_of_chunks() {
        let mut texts: Vec<String> = (0..60).map(|n| "x".repeat(n)).collect();
        texts.extend([
            "\t".into(),
            "a\tb\t\tc".into(),
            "界界界a".into(),
            "e\u{301}e".into(),
        ]);
        for text in &texts {
            for width in 0..25 {
                assert_eq!(
                    chunk_count(text, width),
                    chunks(text, width).len(),
                    "{text:?} at {width}"
                );
            }
        }
    }

    /// Wrapped rows are counted, and built only when visible, in every window position.
    #[test]
    fn wrapped_windows_match_the_whole_document() {
        let mut src = String::from("--- /dev/null\n+++ b/w.rs\n@@ -0,0 +1,8 @@\n");
        for i in 0..8 {
            let _ = writeln!(src, "+{}", "abcdefghij".repeat(i));
        }
        let mut a = ReviewApp::from_review(&parse(&src).unwrap());
        a.handle(AppEvent::ToggleWrap);
        let palette = ThemeKind::Dark.palette();
        let (whole, _) = diff_document(&a, &palette, 30);
        for delta in 0..whole.len() {
            for height in [1, 2, 3] {
                let w = diff_window(&a, &palette, 30, delta, height);
                let want: Vec<String> = whole.iter().skip(delta).take(height).map(text).collect();
                assert_eq!(
                    w.lines.iter().map(text).collect::<Vec<_>>(),
                    want,
                    "{delta}"
                );
            }
        }
    }

    /// Only the viewport is built, and the walk stops once it is full: a frame no longer
    /// costs the whole review (bug hunt 2026-11-01: 7.2 s per key at 900,000 lines).
    #[test]
    fn a_window_walk_stops_after_the_viewport() {
        let palette = ThemeKind::Dark.palette();
        let a = big_review(5_000);
        let mut count = Rows::new(0..0, false);
        let sections = document(&mut count, &a, &palette, 80, None);
        assert_eq!(count.lines.len(), 0);
        assert!(count.next > 5_000);
        assert_eq!(sections.len(), 3);
        let mut rows = Rows::new(10..30, true);
        document(&mut rows, &a, &palette, 80, Some(&sections));
        assert_eq!(rows.lines.len(), 20);
        assert!(rows.next <= 31, "walked {} rows", rows.next);
        // A section before the window is skipped by its known extent, not walked.
        let mid = sections[1].start;
        let mut rows = Rows::new(mid..mid + 3, true);
        let walked = document(&mut rows, &a, &palette, 80, Some(&sections));
        assert_eq!(walked[0], sections[0]);
        assert!(text(&rows.lines[0]).contains("m.txt"), "{:?}", rows.lines);
        let mut skipped = Rows::new(sections[0].end..sections[0].end + 1, true);
        let skipped_sections = document(&mut skipped, &a, &palette, 80, Some(&sections));
        assert_eq!(skipped_sections[0], sections[0]);
        assert_eq!(text(&skipped.lines[0]), "");
    }

    #[test]
    fn wrap_and_truncate_behave() {
        assert!(
            wrap("alpha beta gamma", 5)
                .iter()
                .all(|l| l.chars().count() <= 5)
        );
        assert_eq!(wrap("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
        assert_eq!(chunks("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
        assert_eq!(truncate_pad("hi", 5).chars().count(), 5);
        assert_eq!(truncate_pad("hello world", 5), "hello");
    }

    #[test]
    fn pair_hunk_zips_change_block() {
        let files = parse(DIFF).unwrap();
        let pairs = pair_hunk(&files[0].patch_twin.hunks[0].lines);
        assert!(pairs.iter().any(|(l, r)| {
            l.is_some_and(|x| x.kind == PatchLineKind::Removed)
                && r.is_some_and(|y| y.kind == PatchLineKind::Added)
        }));
    }

    #[test]
    fn base_of_strips_dirs() {
        assert_eq!(base_of("a/b/c.rs"), "c.rs");
        assert_eq!(base_of("c.rs"), "c.rs");
    }

    #[test]
    fn note_box_title_escapes_malicious_anchor_path() {
        // Regression: FINDING-001 — the anchor (file path) in the note-box title
        // must pass through display_safe before reaching the Span, otherwise an
        // attacker-controlled filename containing ESC/CSI/OSC bytes reaches the
        // terminal and can poison the reviewer's scrollback or hijack the clipboard.
        use deep_diff_forge_core::{AnnotationAnchor, AnnotationProvenance};
        let evil_path = "src/\x1b[2J\x1b]52;;evilpayload\x07evil.rs".to_string();
        let note = AgentAnnotation {
            id: "test-id".to_string(),
            anchor: AnnotationAnchor::File {
                path: evil_path.clone(),
            },
            body: "safe body".to_string(),
            provenance: AnnotationProvenance {
                agent: "system".to_string(),
                model: None,
                evidence: vec!["src/evil.rs:1".to_string()],
            },
            grounded: true,
        };
        let palette = ThemeKind::Dark.palette();
        let lines = note_box(&note, &palette, 80);
        let all_text: String = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.as_ref()))
            .collect();
        assert!(
            !all_text.contains('\x1b'),
            "raw ESC escaped into note-box title: {all_text:?}"
        );
        assert!(
            !all_text.contains('\x07'),
            "raw BEL (OSC terminator) in note-box title: {all_text:?}"
        );
        // The sanitised representation of ESC should appear instead.
        assert!(
            all_text.contains("\\x1b") || all_text.contains("\\u{1b}"),
            "no visible escape representation found in sanitised title"
        );
    }

    #[test]
    fn kind_style_distinguishes_changes() {
        let p = ThemeKind::Dark.palette();
        assert_eq!(kind_style(PatchLineKind::Added, &p).0, '+');
        assert_eq!(kind_style(PatchLineKind::Removed, &p).0, '-');
        assert_eq!(kind_style(PatchLineKind::Context, &p).0, ' ');
        assert!(kind_style(PatchLineKind::Context, &p).2.is_none());
    }
}
