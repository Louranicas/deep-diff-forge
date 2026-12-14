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

use crate::cells::{
    DrawnChunks, drawn_clip, drawn_fit, drawn_row_count, drawn_width, drawn_width_past, drawn_wrap,
    row_text, row_text_head,
};
use crate::paint::{needs_escaping, row_spans, safe_span};
use crate::state::{LayoutMode, ReviewApp};
use crate::theme::Palette;
use deep_diff_forge_agent::{AnnotationSource, anchor_path, grounding_of, source_of};
use deep_diff_forge_core::{
    AgentAnnotation, PatchHunk, PatchLine, PatchLineKind, ReviewFile, display_safe,
};
use deep_diff_forge_graph::change_counts;
use deep_diff_forge_projection::{
    LOSSY, NO_NEWLINE, cell_width, expand_tabs, gutter_width, line_notes, renders_alike,
};
use deep_diff_forge_syntax::{Language, detect_language};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

mod judge;
mod kept;

use judge::{FrameJudge, Mode};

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
    /// The frame's footer, when its added width-model work was cut short (lane TUI-W row 5 and fix
    /// round row 5; Vesper's answers 3 and 4).
    pub(crate) footer: Option<Footer>,
}

/// Sets this thread's look-alike budgets (tests of other modules).
#[cfg(test)]
pub(crate) fn set_test_budgets(budgets: Option<(usize, usize)>) {
    judge::TEST_BUDGETS.with(|b| b.set(budgets));
}

/// The frame's budget footer (Vesper's answer 4, §3): the long warning whenever its whole wrapped
/// text and at least one document row fit; else the compact two rows; below 22 by 3 inner cells,
/// a resize state and no document. Never a prefix of either form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Footer {
    /// Rows of their own at the pane's foot, whole; `lines` holds that many rows fewer than the
    /// height asked for, at least one.
    Rows(Vec<String>),
    /// The pane is too small for a document row and the compact footer: the resize text, where it
    /// fits whole (`RESIZE` from 6 columns, `Resize pane (22x3)` from 18), and no document row.
    Resize(Option<&'static str>),
}

/// The footer for `skipped` base-only pairs in an inner pane of `width` by `height` cells.
fn footer_for(skipped: usize, width: usize, height: usize) -> Footer {
    let (min_width, min_height) = judge::FOOTER_MIN;
    if width < min_width || height < min_height {
        return Footer::Resize(if height == 0 {
            None
        } else if width >= judge::RESIZE_LONG.len() {
            Some(judge::RESIZE_LONG)
        } else if width >= judge::RESIZE_SHORT.len() {
            Some(judge::RESIZE_SHORT)
        } else {
            None
        });
    }
    let long = wrap(&judge::long_summary(skipped), width);
    if long.len() < height {
        Footer::Rows(long)
    } else {
        Footer::Rows(judge::compact_summary(skipped))
    }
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
    count.judge = FrameJudge::of(judge::Document {
        id: app.document_id(),
        width,
        side: app.layout() == LayoutMode::SideBySide,
        wrap: app.wrap_lines(),
    });
    let sections = document(&mut count, app, palette, width, None);
    let total = count.next;
    let base = sections
        .get(app.selected_index())
        .map_or(0, |section| section.start);
    let offset = base.saturating_add(delta).min(total.saturating_sub(1));
    // The count walk judges pairs in document order. The window walk reuses those results for
    // unequal texts and answers equal texts directly.
    let footer = count
        .judge
        .skipped_when_spent()
        .map(|skipped| footer_for(skipped, width, height));
    let height = match &footer {
        Some(Footer::Rows(rows)) => height - rows.len(),
        Some(Footer::Resize(_)) => 0,
        None => height,
    };
    let mut rows = Rows::new(offset..offset.saturating_add(height), true);
    rows.judge = std::mem::take(&mut count.judge);
    rows.notes = std::mem::take(&mut count.notes);
    document(&mut rows, app, palette, width, Some(&sections));
    DocumentWindow {
        lines: rows.lines,
        total,
        offset,
        footer,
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
    /// The frame's look-alike judgements and its added-work budget (lane TUI-W row 5).
    judge: FrameJudge,
    /// The frame's note rows, wrapped once for each note and indent (lane TUI-W3 row 1).
    notes: NoteLayouts,
}

impl Rows {
    fn new(window: Range<usize>, stop: bool) -> Self {
        Self {
            next: 0,
            window,
            stop,
            lines: Vec::new(),
            judge: FrameJudge::default(),
            notes: NoteLayouts::default(),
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
        inline_notes(
            rows,
            line,
            pair.map(|r| &hunk.lines[r]),
            lang,
            palette,
            options,
        );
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

/// One line's payload rows as the base's look-alike reading counts them, one at a time (lane
/// TUI-W row 3; Vesper's answer 8): with wrap on, the rows `projection::wrap_cells` gives at
/// `painted` cells (a grapheme wider than that as `?`); else the one row `projection::clip_cells`
/// gives. Built on the line's safe text with its tabs expanded, as those functions expand them, and
/// measured as they measure (`projection::cell_width` of each grapheme): the base's reading is
/// kept as it was, and only its rows are no longer built all at once (a 31 MiB pair, wrapped side
/// by side at 40 columns, held 1.25 GB). `painted` is at least one.
struct BaseRows<'a> {
    graphemes: unicode_segmentation::Graphemes<'a>,
    /// The declared width model the rows are measured in (lane TUI-W row 5): the base's
    /// `projection::cell_width`, or unicode-width's CJK reading.
    width_of: fn(&str) -> usize,
    width: usize,
    wrap: bool,
    pending: Option<&'a str>,
    given: usize,
    done: bool,
}

impl<'a> BaseRows<'a> {
    fn new(expanded: &'a str, painted: usize, wrap: bool, width_of: fn(&str) -> usize) -> Self {
        use unicode_segmentation::UnicodeSegmentation;
        Self {
            graphemes: expanded.graphemes(true),
            width_of,
            width: painted.max(1),
            wrap,
            pending: None,
            given: 0,
            done: false,
        }
    }
}

// The largest row capacity a `BaseRows` gave on this thread (lane TUI-W row 3: the retained
// state of the streamed reading, measured by its member).
#[cfg(test)]
thread_local! {
    static BASE_ROW_PEAK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Iterator for BaseRows<'_> {
    type Item = String;

    fn next(&mut self) -> Option<String> {
        let row = self.next_row();
        #[cfg(test)]
        if let Some(row) = &row {
            BASE_ROW_PEAK.with(|peak| peak.set(peak.get().max(row.capacity())));
        }
        row
    }
}

impl BaseRows<'_> {
    fn next_row(&mut self) -> Option<String> {
        if self.done {
            return None;
        }
        let mut row = String::new();
        let mut used = 0;
        if !self.wrap {
            self.done = true;
            for grapheme in self.graphemes.by_ref() {
                let cells = (self.width_of)(grapheme);
                if used + cells > self.width {
                    break;
                }
                row.push_str(grapheme);
                used += cells;
            }
            return Some(row);
        }
        loop {
            let Some(grapheme) = self.pending.take().or_else(|| self.graphemes.next()) else {
                self.done = true;
                return (!row.is_empty() || self.given == 0).then(|| {
                    self.given += 1;
                    row
                });
            };
            let cells = (self.width_of)(grapheme);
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

/// Whether a payload row paints only blanks (nothing, spaces or space separators).
fn blank_row(row: &str) -> bool {
    row.is_empty() || renders_alike(row, "", str::to_owned)
}

/// Whether two different lines paint the same payload rows in this mode: the look-alike
/// judgement on the rows as they will be painted (after tab expansion, cutting or wrapping, and
/// the `?` for a grapheme wider than the cells left), old against new, row for row, each row's
/// trailing blanks and space separators read as blanks, rows that paint only blanks at the end of
/// either line left out (lane TUI, TUI-04c: with wrap on and one text cell, `界` against `国`
/// painted `?` twice with no note, because the judgement read the text before wrapping). The quick
/// "no" of [`quick_witness`] holds in every mode: an ASCII glyph in a painted cell is painted as
/// itself. The rows are read a pair at a time ([`BaseRows`]): two rows are alike when their seen
/// cells are the same, and a row with no partner must be blank; the answer is the one the whole
/// rows gave (`paints_alike_whole`, kept under test as the oracle; lane TUI-W row 3).
#[cfg(test)]
fn paints_alike(old: &str, new: &str, painted: usize, wrap_lines: bool) -> bool {
    base_reading(old, new, painted, wrap_lines).alike
}

/// The base's reading's answer, and where its quick "no" found the lines' first difference (lane
/// TUI-W row 5: the quick proof of the added readings reuses that witness and scans no prefix
/// again).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BaseAnswer {
    alike: bool,
    /// The byte where the lines first differ, when the base's quick "no" answered.
    witness: Option<usize>,
}

/// The base's look-alike reading (`paints_alike`), with its quick "no"'s witness.
fn base_reading(old: &str, new: &str, painted: usize, wrap_lines: bool) -> BaseAnswer {
    let differ = |witness| BaseAnswer {
        alike: false,
        witness,
    };
    if old == new {
        return differ(None);
    }
    if let Some(at) = quick_witness(old, new, judged_limit(painted, wrap_lines)) {
        return differ(Some(at));
    }
    if painted == 0 {
        return BaseAnswer {
            alike: true,
            witness: None,
        };
    }
    BaseAnswer {
        alike: reads_alike(old, new, painted, wrap_lines, cell_width),
        witness: None,
    }
}

/// The string reading of the declared width model `width_of`: both lines' rows (cut, or wrapped
/// at `painted` cells, `?` for a grapheme wider than a row), read a pair at a time; rows alike when
/// their seen cells are the same, a row with no partner blank. `painted` is at least one.
fn reads_alike(
    old: &str,
    new: &str,
    painted: usize,
    wrap_lines: bool,
    width_of: fn(&str) -> usize,
) -> bool {
    let (old_safe, new_safe) = (display_safe(old), display_safe(new));
    let (old_text, new_text) = (expand_tabs(&old_safe), expand_tabs(&new_safe));
    let mut old_rows = BaseRows::new(&old_text, painted, wrap_lines, width_of);
    let mut new_rows = BaseRows::new(&new_text, painted, wrap_lines, width_of);
    loop {
        match (old_rows.next(), new_rows.next()) {
            (None, None) => return true,
            (Some(x), Some(y)) => {
                if x != y && !renders_alike(&x, &y, str::to_owned) {
                    return false;
                }
            }
            (Some(row), None) | (None, Some(row)) => {
                if !blank_row(&row) {
                    return false;
                }
            }
        }
    }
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
    let longest = note.split_whitespace().map(drawn_width).max().unwrap_or(0);
    if cells.saturating_sub(indent) >= longest {
        indent
    } else {
        0
    }
}

/// A note row's layout: the indent, the cells after it, and the wrapped pieces of the note on each
/// side (an inline note on the left only; a side the note is not on has none).
struct NoteLayout {
    indent: usize,
    room: usize,
    left: Vec<String>,
    right: Vec<String>,
}

impl NoteLayout {
    /// The rows the note takes: its longer side's pieces.
    fn rows(&self) -> usize {
        self.left.len().max(self.right.len())
    }
}

/// A note's place: the address and length of each side's text.
type NotePlace = Option<(usize, usize)>;

/// One frame's note layouts, keyed by the left and right note locations, requested indent and cell
/// width. Each present note is identified by its static slice address and length. Identical text at
/// different addresses can occupy separate entries.
#[derive(Default)]
struct NoteLayouts {
    laid: HashMap<(NotePlace, NotePlace, usize, usize), Rc<NoteLayout>>,
}

impl NoteLayouts {
    /// The layout of `left` and `right` in `cells` cells, indented by `indent` where the cells
    /// after it hold the notes' longest word ([`note_indent`]).
    fn of(
        &mut self,
        (left, right): (Option<&'static str>, Option<&'static str>),
        indent: usize,
        cells: usize,
    ) -> Rc<NoteLayout> {
        let place = |note: Option<&str>| note.map(|n| (n.as_ptr() as usize, n.len()));
        let key = (place(left), place(right), indent, cells);
        if let Some(laid) = self.laid.get(&key) {
            return Rc::clone(laid);
        }
        #[cfg(test)]
        NOTES_LAID.with(|laid| laid.set(laid.get() + 1));
        let longest = left
            .into_iter()
            .chain(right)
            .fold(String::new(), |all, n| all + " " + n);
        let indent = note_indent(indent, cells, &longest);
        let room = cells.saturating_sub(indent).max(1);
        let laid = Rc::new(NoteLayout {
            indent,
            room,
            left: left.map_or_else(Vec::new, |n| wrap(n, room)),
            right: right.map_or_else(Vec::new, |n| wrap(n, room)),
        });
        self.laid.insert(key, Rc::clone(&laid));
        laid
    }
}

// The note layouts made on this thread (lane TUI-W3 row 1: its member counts them).
#[cfg(test)]
thread_local! {
    pub(crate) static NOTES_LAID: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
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
    // The look-alike judgement (lane TUI-W row 5): the base's reading first, then the declared
    // width models; its note, if any, after the flags'.
    let judged = pair.and_then(|old| {
        rows.judge
            .judge(old, line, lang, palette, Mode::Inline(options))
            .note()
    });
    inline_note_rows(
        rows,
        line_notes(line.lossy, line.no_newline).chain(judged),
        palette,
        options,
    );
}

/// The rows of an inline row's `notes`, each wrapped in the cells after its indent.
fn inline_note_rows(
    rows: &mut Rows,
    notes: impl Iterator<Item = &'static str>,
    palette: &Palette,
    options: RowOptions,
) {
    #[cfg(test)]
    if judge::PATHS_OF_079836DD.with(std::cell::Cell::get) {
        return inline_note_rows_of_079836dd(rows, notes, palette, options);
    }
    for note in notes {
        let laid = rows.notes.of(
            (Some(note), None),
            inline_note_indent(options),
            options.width,
        );
        // Only a row inside the window is built; every row is counted (lane TUI-W3 row 1).
        if !rows.wants(laid.rows()) {
            rows.next += laid.rows();
            continue;
        }
        for piece in &laid.left {
            rows.push(|| {
                Line::from(vec![
                    Span::raw(" ".repeat(laid.indent)),
                    Span::styled(piece.clone(), note_style(palette)),
                ])
            });
        }
    }
}

/// [`inline_note_rows`] as it was at commit `079836dd`, before lane TUI-W3: the oracle its rows
/// are compared with.
#[cfg(test)]
fn inline_note_rows_of_079836dd(
    rows: &mut Rows,
    notes: impl Iterator<Item = &'static str>,
    palette: &Palette,
    options: RowOptions,
) {
    for note in notes {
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

/// The base reading's quick "no" (tests).
#[cfg(test)]
fn surely_differs(old: &str, new: &str, limit: Option<usize>) -> bool {
    quick_witness(old, new, limit).is_some()
}

/// The quick "no" of the look-alike judgement, for the common pair: the first byte where the
/// lines differ follows printable ASCII (one cell each, unchanged by escaping), lies inside the
/// `limit` cells shown, is printable ASCII in both lines and a visible glyph in at least one, so
/// the two rows differ in that cell (a glyph against another glyph or a blank), cut or wrapped.
/// Its answer is that byte (the witness), or none. The count walk judges every pair on every frame.
fn quick_witness(old: &str, new: &str, limit: Option<usize>) -> Option<usize> {
    let (a, b) = (old.as_bytes(), new.as_bytes());
    a.iter().zip(b).position(|(x, y)| x != y).filter(|&at| {
        limit.is_none_or(|limit| at < limit)
            && a[..at].iter().all(|c| (0x20..0x7f).contains(c))
            && (0x20..0x7f).contains(&a[at])
            && (0x20..0x7f).contains(&b[at])
            && (a[at].is_ascii_graphic() || b[at].is_ascii_graphic())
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
        side_notes(rows, pair, lang, palette, (col, options.wrap_lines));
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
                side_notes(rows, *pair, lang, palette, (col, options.wrap_lines));
            }
        }
        if let Some(pair) = flag {
            push_side_row(rows, pair, lang, palette, col, options.wrap_lines);
            side_notes(rows, pair, lang, palette, (col, options.wrap_lines));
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

/// Spans cut to `cells` terminal cells (whole graphemes) and padded to exactly that with blanks of
/// style `pad`: a side-by-side cell keeps its column when its number field is wider than the
/// column (lane TUI closing, row 1: the cell pushed the divider and the other side out of the
/// pane). It is the one place a side's cell is cut and padded to its column, in the renderer's
/// cells (lane TUI-W row 4b: the text's own pad before it, a second count with no effect on any
/// frame, is gone).
fn clip_spans(spans: Vec<Span<'static>>, cells: usize, pad: Style) -> Vec<Span<'static>> {
    let mut out = Vec::with_capacity(spans.len() + 1);
    let mut used = 0;
    for span in spans {
        let width = drawn_width(&span.content);
        if used + width <= cells {
            used += width;
            out.push(span);
            continue;
        }
        let cut = drawn_clip(&span.content, cells - used);
        used += drawn_width(&cut);
        out.push(Span::styled(cut, span.style));
        break;
    }
    if used < cells {
        out.push(Span::styled(" ".repeat(cells - used), pad));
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
    (col, wrap_lines): (Col, bool),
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
    // What the column prints: nothing when no text cell is painted, all of it with wrap on, else
    // cut at its edge.
    if let (Some(l), Some(r)) = pair
        && let Some(note) = rows
            .judge
            .judge(l, r, lang, palette, Mode::Side(col, wrap_lines))
            .note()
    {
        notes.push((Some(note), Some(note)));
    }
    side_note_rows(rows, notes, palette, col);
}

/// The rows of a side-by-side pair's `notes`, each side's note wrapped in its cell.
fn side_note_rows(
    rows: &mut Rows,
    notes: Vec<(Option<&'static str>, Option<&'static str>)>,
    palette: &Palette,
    col: Col,
) {
    #[cfg(test)]
    if judge::PATHS_OF_079836DD.with(std::cell::Cell::get) {
        return side_note_rows_of_079836dd(rows, notes, palette, col);
    }
    for (l, r) in notes {
        // A note starts at the marker column of its cell, after the bar and the number field,
        // unless the column is too narrow for that (then at the cell's first column).
        let laid = rows.notes.of((l, r), col.num + 2, col.cells);
        // Only a row inside the window is built; every row is counted (lane TUI-W3 row 1).
        if !rows.wants(laid.rows()) {
            rows.next += laid.rows();
            continue;
        }
        for k in 0..laid.rows() {
            rows.push(|| {
                let cell = |pieces: &[String]| {
                    let text = pieces.get(k).map_or("", String::as_str);
                    Span::styled(
                        format!("{}{}", " ".repeat(laid.indent), drawn_fit(text, laid.room)),
                        note_style(palette),
                    )
                };
                Line::from(vec![
                    cell(&laid.left),
                    Span::styled(" │ ", Style::default().fg(palette.border)),
                    cell(&laid.right),
                ])
            });
        }
    }
}

/// [`side_note_rows`] as it was at commit `079836dd`, before lane TUI-W3: the oracle its rows are
/// compared with.
#[cfg(test)]
fn side_note_rows_of_079836dd(
    rows: &mut Rows,
    notes: Vec<(Option<&'static str>, Option<&'static str>)>,
    palette: &Palette,
    col: Col,
) {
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
                    format!("{}{}", " ".repeat(indent), drawn_fit(text, room)),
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
    // As inline: no wrapped rows where no text cell is painted.
    if !wrap_lines || side_text_cells(col) == 0 {
        rows.push(|| side_row(pair, lang, palette, col));
        return;
    }
    let width = side_text_width(col);
    let count_of =
        |cell: Option<&PatchLine>| cell.map_or(1, |line| chunk_count(&row_text(&line.text), width));
    let count = count_of(pair.0).max(count_of(pair.1));
    if !rows.wants(count) {
        rows.next += count;
        return;
    }
    // Each side's rows one at a time (lane TUI-W row 4): only the rows up to the window's end are
    // made, and only those inside it are built; the per-line facts once per line.
    let (left_safe, right_safe) = (
        pair.0.map(|line| row_text(&line.text)),
        pair.1.map(|line| row_text(&line.text)),
    );
    let (left_text, right_text) = (
        left_safe.as_deref().map(expand_tabs),
        right_safe.as_deref().map(expand_tabs),
    );
    let mut left = left_text
        .as_deref()
        .map(|text| DrawnChunks::new(text, width));
    let mut right = right_text
        .as_deref()
        .map(|text| DrawnChunks::new(text, width));
    let escaped = |cell: Option<&PatchLine>| cell.is_some_and(|line| needs_escaping(&line.text));
    let (left_escaped, right_escaped) = (escaped(pair.0), escaped(pair.1));
    for k in 0..count {
        if rows.next >= rows.window.end {
            rows.next += count - k;
            return;
        }
        let (left_piece, right_piece) = (
            left.as_mut().and_then(Iterator::next),
            right.as_mut().and_then(Iterator::next),
        );
        rows.push(|| {
            side_wrapped_row(
                pair,
                (k, left_piece.as_deref(), right_piece.as_deref()),
                (left_escaped, right_escaped),
                lang,
                palette,
                col,
            )
        });
    }
}

/// The `k`th row of a wrapped side-by-side pair from each side's `k`th piece (none past a side's
/// last row): the pane's row and the judgement's (lane TUI-W row 5).
fn side_wrapped_row(
    pair: (Option<&PatchLine>, Option<&PatchLine>),
    (k, left_piece, right_piece): (usize, Option<&str>, Option<&str>),
    (left_escaped, right_escaped): (bool, bool),
    lang: Language,
    palette: &Palette,
    col: Col,
) -> Line<'static> {
    let cell =
        |line: Option<&PatchLine>, piece: Option<&str>, right_side: bool, escaped: bool| match (
            line, piece,
        ) {
            (Some(line), Some(piece)) => side_cell_text(
                line,
                right_side,
                lang,
                palette,
                col,
                (piece, k > 0, escaped),
            ),
            _ => vec![Span::raw(" ".repeat(col.cells))],
        };
    let mut spans = cell(pair.0, left_piece, false, left_escaped);
    spans.push(Span::styled(" │ ", Style::default().fg(palette.border)));
    spans.extend(cell(pair.1, right_piece, true, right_escaped));
    Line::from(spans)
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
    let width = inline_text_width(options);
    let safe = row_text_head(&line.text, width);
    let escaped = needs_escaping(&line.text);
    // The row is cut to the cells it paints before its spans are made (lane TUI-W fix round,
    // row 2; the Claude reviewer's M1): the whole line's spans, one per code-point token, took
    // 1.88 GB for one line of 15 million U+0301 where the renderer shows a few dozen cells. A row
    // whose text fills its cells or runs past them gets no pad, as before the cut: a wide
    // character the last cell cannot hold leaves that cell as the renderer leaves it.
    let expanded = expand_tabs(&safe);
    let fills = drawn_width_past(&expanded, width) >= width;
    let shown = drawn_clip(&expanded, inline_text_cells(options));
    #[cfg(test)]
    INLINE_SHOWN_PEAK.with(|peak| peak.set(peak.get().max(shown.len())));
    inline_row_chunk(
        line,
        lang,
        palette,
        options,
        &shown,
        (false, escaped, fills),
    )
}

// The longest text an unwrapped inline row gave its spans on this thread (lane TUI-W fix round,
// row 2: its member bounds it).
#[cfg(test)]
thread_local! {
    pub(crate) static INLINE_SHOWN_PEAK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn inline_rows(
    rows: &mut Rows,
    line: &PatchLine,
    lang: Language,
    palette: &Palette,
    options: RowOptions,
) {
    // With no text cell painted, wrapping would only add rows that paint nothing and push the
    // notes below them (lane TUI, TUI-04c: a ten-digit gutter at 40 columns wrapped one line into
    // eighty empty rows): the line keeps one row.
    if !options.wrap_lines || inline_text_cells(options) == 0 {
        rows.push(|| inline_row(line, lang, palette, options));
        return;
    }
    let text_width = inline_text_width(options);
    let safe = row_text(&line.text);
    let count = chunk_count(&safe, text_width);
    if !rows.wants(count) {
        rows.next += count;
        return;
    }
    // The line's rows one at a time (lane TUI-W row 4): made up to the window's end, built only
    // inside it; before, every row of a line that met the window was made at once.
    let expanded = expand_tabs(&safe);
    let escaped = needs_escaping(&line.text);
    let mut pieces = DrawnChunks::new(&expanded, text_width);
    for index in 0..count {
        if rows.next >= rows.window.end {
            rows.next += count - index;
            return;
        }
        let chunk = pieces.next().unwrap_or_default();
        rows.push(|| {
            inline_row_chunk(
                line,
                lang,
                palette,
                options,
                &chunk,
                (index > 0, escaped, false),
            )
        });
    }
}

/// How many rows [`chunks`] splits already-safe text into ([`drawn_row_count`]).
fn chunk_count(safe: &str, width: usize) -> usize {
    drawn_row_count(safe, width)
}

fn inline_row_chunk(
    line: &PatchLine,
    lang: Language,
    palette: &Palette,
    options: RowOptions,
    text: &str,
    (continuation, escaped, fills): (bool, bool, bool),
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
    spans.extend(row_spans(lang, text, escaped, palette, base));
    if bg.is_some() && !fills {
        let text_width = inline_text_width(options);
        let used = drawn_width_past(text, text_width);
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

/// Hard-split already-safe text into rows of `width` painted cells ([`drawn_wrap`]: the
/// renderer's cells, lane TUI-W).
#[cfg(test)]
#[must_use]
fn chunks(text: &str, width: usize) -> Vec<String> {
    drawn_wrap(text, width)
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
    let shown = drawn_clip(&row_text_head(&line.text, text_width), text_width);
    let escaped = needs_escaping(&line.text);
    clip_spans(
        side_cell_spans(
            line,
            &field,
            marker,
            (fg, base, escaped),
            lang,
            palette,
            &shown,
        ),
        col.cells,
        base,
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
    (piece, continuation, escaped): (&str, bool, bool),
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
    let shown = drawn_clip(piece, side_text_width(col));
    clip_spans(
        side_cell_spans(
            line,
            &field,
            marker,
            (fg, base, escaped),
            lang,
            palette,
            &shown,
        ),
        col.cells,
        base,
    )
}

fn side_cell_spans(
    line: &PatchLine,
    field: &str,
    marker: char,
    (fg, base, escaped): (Color, Style, bool),
    lang: Language,
    palette: &Palette,
    shown: &str,
) -> Vec<Span<'static>> {
    let mut spans = vec![
        bar_span(line.kind, palette),
        Span::styled(field.to_string(), Style::default().fg(palette.dim)),
        Span::styled(format!("{marker} "), base.fg(fg)),
    ];
    spans.extend(row_spans(lang, shown, escaped, palette, base));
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
        Some(a) if drawn_width(&header) + 1 + drawn_width(&a) <= width => {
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
    let used = drawn_width(&prefix) + drawn_width(&label) + drawn_width(&suffix) + 2;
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
    let text_width = inner.saturating_sub(lead_in.map_or(0, drawn_width)).max(1);
    for body in wrap(&display_safe(&crate::notes::shown_body(note)), text_width) {
        let pad = text_width.saturating_sub(drawn_width(&body));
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
    if drawn_width(&head) + drawn_width(label) + tail <= w {
        // The anchor after the label, whole or clipped with `…`, or left out when not even one
        // of its cells fits.
        let room = w - drawn_width(&head) - drawn_width(label) - tail;
        let full = format!(" · {anchor}");
        let suffix = if drawn_width(&full) <= room {
            full
        } else if room > 4 {
            format!(" · {}…", drawn_clip(anchor, room - 4))
        } else {
            String::new()
        };
        return (head, label.to_string(), suffix);
    }
    let corner = "╭─ ";
    let label = drawn_clip(label, w.saturating_sub(drawn_width(corner) + tail));
    (corner.to_string(), label, String::new())
}

fn kind_style(kind: PatchLineKind, palette: &Palette) -> (char, Color, Option<Color>) {
    match kind {
        PatchLineKind::Added => ('+', palette.added, Some(palette.added_bg)),
        PatchLineKind::Removed => ('-', palette.removed, Some(palette.removed_bg)),
        PatchLineKind::Context => (' ', palette.fg, None),
    }
}

/// Greedy word-wrap to `width` terminal cells, hard-splitting over-long words. Always
/// returns at least one (possibly empty) line.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        if !cur.is_empty() && drawn_width(&cur) + 1 + drawn_width(word) <= width {
            cur.push(' ');
            cur.push_str(word);
            continue;
        }
        if !cur.is_empty() {
            lines.push(std::mem::take(&mut cur));
        }
        // A word that fits is one piece; a longer one is split at cell boundaries.
        let mut pieces = drawn_wrap(word, width);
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
    use super::judge::COCKPIT_ALIKE;
    use super::*;
    use crate::state::{AppEvent, ReviewApp};
    use crate::theme::ThemeKind;
    use deep_diff_forge_patch::parse;
    use deep_diff_forge_projection::{RENDERS_ALIKE, clip_cells, fit_cells, wrap_cells};

    /// The oracle of lane TUI-W row 3 (Vesper's answer 8): the base's reading as it was before it
    /// was streamed, whole rows at once. The payload rows a line paints with `painted` text cells:
    /// none when there is no cell; with wrap on, the rows `wrap_cells` gives at that width (a
    /// grapheme wider than it painted as `?`, tabs as four spaces); else the one row cut at the
    /// edge. Trailing rows that paint only blanks are left out.
    fn painted_rows(text: &str, painted: usize, wrap_lines: bool) -> Vec<String> {
        if painted == 0 {
            return Vec::new();
        }
        let safe = display_safe(text);
        let mut rows = if wrap_lines {
            wrap_cells(&safe, painted)
        } else {
            vec![clip_cells(&safe, painted)]
        };
        while rows
            .last()
            .is_some_and(|row| row.is_empty() || renders_alike(row, "", str::to_owned))
        {
            rows.pop();
        }
        rows
    }

    /// Whether two different lines paint the same payload rows in this mode: the look-alike
    /// judgement on the rows as they will be painted (after tab expansion, cutting or wrapping, and
    /// the `?` for a grapheme wider than the cells left), old against new, row for row, each row's
    /// trailing blanks and space separators read as blanks (lane TUI, TUI-04c: with wrap on and one
    /// text cell, `界` against `国` painted `?` twice with no note, because the judgement read the
    /// text before wrapping). The quick "no" of [`surely_differs`] holds in every mode: an ASCII
    /// glyph in a painted cell is painted as itself.
    /// (The oracle of row 3, as it was.)
    fn paints_alike_whole(old: &str, new: &str, painted: usize, wrap_lines: bool) -> bool {
        if old == new || surely_differs(old, new, judged_limit(painted, wrap_lines)) {
            return false;
        }
        let (a, b) = (
            painted_rows(old, painted, wrap_lines),
            painted_rows(new, painted, wrap_lines),
        );
        a.len() == b.len()
            && a.iter()
                .zip(&b)
                .all(|(x, y)| x == y || renders_alike(x, y, str::to_owned))
    }

    /// Lane TUI-W row 3 (Vesper's answer 8): the streamed base reading gives the answer the whole
    /// rows gave, for `old`/`new` at every painted width of a set and both wrap modes.
    fn same_answer(old: &str, new: &str, what: &str) {
        same_answer_at(old, new, what, &[0, 1, 2, 3, 4, 5, 7, 10, 23, 51]);
    }

    fn same_answer_at(old: &str, new: &str, what: &str, widths: &[usize]) {
        for &painted in widths {
            for wrap in [false, true] {
                assert_eq!(
                    paints_alike(old, new, painted, wrap),
                    paints_alike_whole(old, new, painted, wrap),
                    "the streamed base reading answers as the whole one: {what}: {old:?} / \
                     {new:?}, {painted} cells, wrap {wrap}"
                );
            }
        }
    }

    /// The units the equivalence members build lines of: every class the base reading treats
    /// apart (ASCII, blanks of each kind, a tab, two-cell, combining, a lone mark, the halfwidth
    /// sound mark, lam with alef, an escape, its literal spelling, a Prepend character).
    const UNITS: [&str; 22] = [
        "a",
        "b",
        "X",
        " ",
        "  ",
        "\u{a0}",
        "\u{2003}",
        "\u{3000}",
        "\t",
        "界",
        "国",
        "e\u{301}",
        "o\u{301}",
        "\u{301}",
        "\u{300}",
        "\u{FF76}\u{FF9E}",
        "\u{644}\u{627}",
        "\u{1b}",
        "\\x1b",
        "\u{600}",
        "\u{200b}",
        "?",
    ];

    /// Every pair of units, alone and inside text, and 20,000 random pairs made by the edits the
    /// note is about (a separator for spaces, a tab for spaces, trailing blanks, one unit changed).
    #[test]
    fn the_streamed_base_reading_answers_as_the_whole_one() {
        for u in UNITS {
            for v in UNITS {
                same_answer(u, v, "unit pair");
                same_answer(&format!("x{u}y{u}"), &format!("x{v}y{u}"), "inside");
                same_answer(
                    &format!("{u}{u}{u}{u}"),
                    &format!("{u}{u}{u}{v}"),
                    "at the end",
                );
                same_answer(u, &format!("{u}{v}"), "appended");
            }
        }
        let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed % (n as u64)).unwrap()
        };
        for _ in 0..20_000 {
            let old: Vec<&str> = (0..next(14)).map(|_| UNITS[next(UNITS.len())]).collect();
            let mut new = old.clone();
            match next(5) {
                0 if !new.is_empty() => {
                    let at = next(new.len());
                    new[at] = UNITS[next(UNITS.len())];
                }
                1 => new.extend([" "; 3].iter().take(1 + next(3))),
                2 => new
                    .iter_mut()
                    .filter(|u| **u == "  ")
                    .for_each(|u| *u = "\u{3000}"),
                3 => new
                    .iter_mut()
                    .filter(|u| **u == "\t")
                    .for_each(|u| *u = "    "),
                _ => new.insert(next(new.len() + 1), UNITS[next(UNITS.len())]),
            }
            same_answer(&old.concat(), &new.concat(), "random");
        }
    }

    /// Long lines: alike over a long prefix, different only at the end, blanks only at the end,
    /// and rows of one cell (Vesper's adversarial long lines).
    #[test]
    fn the_streamed_base_reading_answers_as_the_whole_one_on_long_lines() {
        let a = "a".repeat(100_000);
        let wide = "界".repeat(30_000);
        for (old, new) in [
            (format!("{a}X"), format!("{a}Y")),
            (format!("{a}X"), format!("{a}X   ")),
            (format!("{a}X"), format!("{a}X\u{3000}")),
            (format!("{wide}a"), format!("{wide}b")),
            (format!("{wide}  "), format!("{wide}\u{3000}")),
            (" ".repeat(50_000), "\u{3000}".repeat(25_000)),
        ] {
            same_answer(&old, &new, "long");
        }
    }

    /// The sweep pairs of the lane's step 1 (every 211th scalar value here; every value in the
    /// ignored member below): the scalar against nothing before a letter, against a lone mark,
    /// after a letter, after a number, with a trailing blank, two letters after it, a separator.
    fn sweep_pairs(c: char) -> [(String, String); 7] {
        [
            ("X".into(), format!("{c}X")),
            ("\u{301}X".into(), format!("{c}X")),
            ("aX".into(), format!("a{c}X")),
            ("1;".into(), format!("1{c};")),
            (format!("{c}"), format!("{c} ")),
            (format!("{c}A"), format!("{c}B")),
            (format!("{c}  "), format!("{c}\u{3000}")),
        ]
    }

    #[test]
    fn the_streamed_base_reading_answers_as_the_whole_one_on_sweep_pairs() {
        for c in (0u32..=0x0010_FFFF).step_by(211).filter_map(char::from_u32) {
            for (old, new) in sweep_pairs(c) {
                same_answer_at(&old, &new, "sweep pair", &[0, 1, 2, 3, 51]);
            }
        }
    }

    /// Every scalar value's sweep pairs (run in release: `cargo test --release -p
    /// deep-diff-forge-tui -- --ignored streamed`).
    #[test]
    #[ignore = "every scalar value: run in release"]
    fn the_streamed_base_reading_answers_as_the_whole_one_on_every_scalar() {
        for c in (0u32..=0x0010_FFFF).filter_map(char::from_u32) {
            for (old, new) in sweep_pairs(c) {
                same_answer_at(&old, &new, "sweep pair", &[0, 1, 2, 3, 51]);
            }
        }
    }

    /// The streamed reading's retained rows do not grow with the number of rows: a line of four
    /// million one-cell rows is read with no row larger than a few cells' bytes (before, the
    /// whole rows of both lines were held at once).
    #[test]
    fn the_streamed_base_reading_holds_one_row_a_side() {
        // (`é` first: the quick "no" answers only after printable ASCII.)
        let long = format!("é{}", "ab".repeat(2_000_000));
        for painted in [1, 3, 51] {
            BASE_ROW_PEAK.with(|peak| peak.set(0));
            assert!(!paints_alike(
                &format!("{long}X"),
                &format!("{long}Y"),
                painted,
                true
            ));
            let peak = BASE_ROW_PEAK.with(std::cell::Cell::get);
            assert!(peak > 0 && peak <= 16 + 8 * painted, "{painted}: {peak}");
        }
    }

    /// Lane TUI-W row 4: the pane makes a wrapped line's rows one at a time, up to the window's
    /// end; a line of two million one-cell rows costs a window of ten rows ten rows (plus the
    /// rows before the window's start), inline and side by side, and the window is the
    /// document's.
    #[test]
    fn the_pane_makes_no_line_s_rows_whole() {
        let long = "ab".repeat(1_000_000);
        let patch = format!("--- a/x.txt\n+++ b/x.txt\n@@ -1 +1 @@\n-{long}X\n+{long}Y\n");
        let mut app = ReviewApp::from_review(&parse(&patch).unwrap());
        app.handle(AppEvent::ToggleWrap);
        let palette = ThemeKind::Dark.palette();
        for side in [false, true] {
            if (app.layout() == LayoutMode::SideBySide) != side {
                app.handle(AppEvent::ToggleLayout);
            }
            // At 30 cells a side or less every row holds very few cells.
            for (width, delta) in [(30, 0), (30, 25), (44, 7)] {
                crate::cells::CHUNKS_MADE.with(|made| made.set(0));
                let window = diff_window(&app, &palette, width, delta, 10);
                let made = crate::cells::CHUNKS_MADE.with(std::cell::Cell::get);
                assert_eq!(window.lines.len(), 10, "side {side}, {width}");
                assert!(
                    window.total > 100_000,
                    "side {side}, {width}: {}",
                    window.total
                );
                assert!(
                    made <= 2 * (delta + 10 + 8),
                    "side {side}, {width}: {made} rows made"
                );
            }
        }
    }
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
        // (the cockpit builds the engine's notes itself: KI-253)
        ReviewApp::from_review_with_annotations(&files, Vec::new())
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
        let app = ReviewApp::from_review_with_annotations(&files, notes[engine..].to_vec());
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
            let inline = render(&app, 200);
            // The cockpit's look-alike note is its own text (lane TUI-W fix round, row 4); the
            // printers' is theirs: each surface is read with its own.
            let cockpit = |notes: Vec<String>| -> Vec<String> {
                notes
                    .into_iter()
                    .map(|n| {
                        if n == RENDERS_ALIKE {
                            COCKPIT_ALIKE.to_string()
                        } else {
                            n
                        }
                    })
                    .collect()
            };
            let printed = cockpit(note_texts(&render_inline(&files)));
            assert_eq!(note_texts(&inline), printed, "{name}, inline:\n{inline}");
            app.handle(AppEvent::ToggleLayout);
            let side = render(&app, 200);
            let printed_side = cockpit(note_texts(&render_side_by_side(&files, 60)));
            assert_eq!(
                note_texts(&side),
                printed_side,
                "{name}, side by side:\n{side}"
            );
            // Each case shows the notes it is about, so a layout that lost one cannot pass.
            for &note in expected {
                let note = if note == RENDERS_ALIKE {
                    COCKPIT_ALIKE
                } else {
                    note
                };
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
        assert_eq!(note_texts(&render(&app, 200)), [COCKPIT_ALIKE]);
        app.handle(AppEvent::ToggleLayout);
        assert_eq!(
            note_texts(&render(&app, 200)),
            [COCKPIT_ALIKE, COCKPIT_ALIKE]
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
            let notes = note_texts(&render(&app, 200));
            assert_eq!(
                notes,
                [COCKPIT_ALIKE].repeat(1 + usize::from(side)),
                "side {side}"
            );
            app.handle(AppEvent::ToggleWrap);
            assert_eq!(
                note_texts(&render(&app, 200)).len(),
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
                .filter(|l| text(l).contains("\\ different bytes"))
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
        // Each surface's own note (lane TUI-W fix round, row 4).
        let count = |out: &str| out.matches("\\ differs from its pair").count();
        let count_cockpit = |out: &str| out.matches("\\ different bytes").count();
        let surfaces = |patch: &str| {
            let files = parse(patch).unwrap();
            let mut app = ReviewApp::from_review(&files);
            let cockpit_inline = count_cockpit(&render(&app, 100));
            app.handle(AppEvent::ToggleLayout);
            let cockpit_side = count_cockpit(&render(&app, 100));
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

    /// Lane TUI-W fix round, row 4 (Astra's report, A-H1, her two fixtures): a pair the CJK reading
    /// finds alike while the renderer shows its differing letters gets the cockpit's own note,
    /// which says that a width model finds the bytes alike, and both letters stay visible: 36
    /// U+00B7 then X against Y, inline at 100 by 42; 16 U+00B7, side by side.
    #[test]
    fn astra_s_dots_get_the_cockpit_s_note_and_both_letters_show() {
        let normal = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        for (dots, side) in [(36, false), (16, true)] {
            let dots = "\u{b7}".repeat(dots);
            let patch = format!("--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-{dots}X\n+{dots}Y\n");
            let mut app = ReviewApp::from_review(&parse(&patch).unwrap());
            if side {
                app.handle(AppEvent::ToggleLayout);
            }
            let pane = pane_rows(&app, 100, 42);
            let what = format!("side {side}: {pane:#?}");
            assert!(
                pane.iter().any(|r| r.contains(&format!("{dots}X"))),
                "{what}"
            );
            assert!(
                pane.iter().any(|r| r.contains(&format!("{dots}Y"))),
                "{what}"
            );
            if side {
                assert!(side_text(&pane, false).contains(COCKPIT_ALIKE), "{what}");
                assert!(side_text(&pane, true).contains(COCKPIT_ALIKE), "{what}");
            } else {
                assert!(normal(&pane.join(" ")).contains(COCKPIT_ALIKE), "{what}");
            }
            assert!(!pane.join(" ").contains("differs from its pair"), "{what}");
        }
    }

    /// Lane TUI-W fix round, row 5 (Vesper's answer 4, §3): the footer's form by the inner pane's
    /// size: the long warning where its whole wrapped text and one document row fit, else the
    /// compact two rows (exactly 22 by 3 included), and below 22 columns or 3 rows the resize state
    /// (`Resize pane (22x3)` from 18 columns, `RESIZE` from 6, nothing below); one column and one
    /// row below each boundary.
    #[test]
    fn the_footer_s_form_follows_the_pane_s_size() {
        use judge::{COMPACT_HEAD, RESIZE_LONG, RESIZE_SHORT, compact_summary, long_summary};
        for width in [22_usize, 30, 40, 100] {
            let long = wrap(&long_summary(5), width);
            let rows = long.len();
            assert_eq!(
                footer_for(5, width, rows + 1),
                Footer::Rows(long.clone()),
                "{width}"
            );
            assert_eq!(
                footer_for(5, width, rows + 7),
                Footer::Rows(long),
                "{width}"
            );
            if rows >= 3 {
                assert_eq!(
                    footer_for(5, width, rows),
                    Footer::Rows(compact_summary(5)),
                    "{width}"
                );
            }
            assert_eq!(
                footer_for(5, width, 2),
                Footer::Resize(Some(RESIZE_LONG)),
                "{width}"
            );
        }
        assert_eq!(footer_for(5, 22, 3), Footer::Rows(compact_summary(5)));
        assert_eq!(footer_for(5, 21, 3), Footer::Resize(Some(RESIZE_LONG)));
        assert_eq!(footer_for(5, 21, 50), Footer::Resize(Some(RESIZE_LONG)));
        assert_eq!(footer_for(5, 18, 1), Footer::Resize(Some(RESIZE_LONG)));
        assert_eq!(footer_for(5, 17, 3), Footer::Resize(Some(RESIZE_SHORT)));
        assert_eq!(footer_for(5, 6, 1), Footer::Resize(Some(RESIZE_SHORT)));
        assert_eq!(footer_for(5, 5, 3), Footer::Resize(None));
        assert_eq!(footer_for(5, 6, 0), Footer::Resize(None));
        assert_eq!(compact_summary(1), [COMPACT_HEAD, "Base-only pairs: 1"]);
        assert_eq!(
            compact_summary(9998),
            [COMPACT_HEAD, "Base-only pairs: 9998"]
        );
        assert_eq!(
            compact_summary(9999),
            [COMPACT_HEAD, "Base-only pairs: 9999+"]
        );
        assert!(long_summary(9998).ends_with("released reading: 9998)"));
        assert!(long_summary(9999).ends_with("released reading: 9999 or more)"));
        // Every footer row fits the narrowest pane whole.
        for row in compact_summary(9999)
            .iter()
            .chain([&RESIZE_LONG.to_string()])
        {
            assert!(row.len() <= 22, "{row}");
        }
    }

    /// Lane TUI-W fix round, row 5: 9998, 9999 and 10000 pairs given only the released reading,
    /// counted by real frames (a frame budget of nothing), inline and side by side: the long form's
    /// count and the compact form's (`9999+` from 9999 on); the document keeps its rows above.
    #[test]
    fn the_footer_counts_9998_9999_and_10000_base_only_pairs() {
        let palette = ThemeKind::Dark.palette();
        set_test_budgets(Some((usize::MAX, 0)));
        for (pairs, long, compact) in [
            (9998, "9998)", "Base-only pairs: 9998"),
            (9999, "9999 or more)", "Base-only pairs: 9999+"),
            (10000, "9999 or more)", "Base-only pairs: 9999+"),
        ] {
            let mut patch = format!("--- a/x.txt\n+++ b/x.txt\n@@ -1,{pairs} +1,{pairs} @@\n");
            for i in 0..pairs {
                let _ = writeln!(patch, "-\u{e9}{i}");
            }
            for i in 0..pairs {
                let _ = writeln!(patch, "+\u{e8}{i}");
            }
            let mut app = ReviewApp::from_review(&parse(&patch).unwrap());
            for side in [false, true] {
                if (app.layout() == LayoutMode::SideBySide) != side {
                    app.handle(AppEvent::ToggleLayout);
                }
                let roomy = diff_window(&app, &palette, 120, 0, 40);
                match roomy.footer {
                    Some(Footer::Rows(rows)) => {
                        assert!(
                            rows.join(" ").ends_with(long),
                            "{pairs}, side {side}: {rows:?}"
                        );
                    }
                    other => panic!("{pairs}, side {side}: {other:?}"),
                }
                assert_eq!(roomy.lines.len(), 40 - 2, "{pairs}, side {side}");
                let small = diff_window(&app, &palette, 24, 0, 4);
                assert_eq!(
                    small.footer,
                    Some(Footer::Rows(vec![
                        "Width budget reached".into(),
                        compact.into()
                    ])),
                    "{pairs}, side {side}"
                );
                assert_eq!(small.lines.len(), 2, "{pairs}, side {side}");
            }
        }
        set_test_budgets(None);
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
                || all.contains(COCKPIT_ALIKE)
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
                        || (left.contains(COCKPIT_ALIKE) && right.contains(COCKPIT_ALIKE)),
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

    /// The rows of the diff pane as painted: the document's rows from the top, each cut at the
    /// pane's edge as ratatui cuts it (a grapheme that does not fit is not drawn) and padded to
    /// the pane's width with the blanks of its background.
    fn painted_pane(app: &ReviewApp, width: usize, height: usize) -> Vec<String> {
        diff_window(app, &ThemeKind::Dark.palette(), width, 0, height)
            .lines
            .iter()
            .map(|line| fit_cells(&text(line), width))
            .collect()
    }

    /// The payload rows a pane paints for the line whose marker is `marker`: its first row and the
    /// `↳` rows after it, the cells after `lead`, trailing blanks dropped; with `cell` the side's
    /// cells of a side-by-side row (`(start, width)`). None painted when the marker column is not
    /// in the pane.
    fn painted_payload(
        pane: &[String],
        marker: char,
        marker_at: usize,
        lead: usize,
        cell: Option<(usize, usize)>,
    ) -> Vec<String> {
        let cut = |row: &String| -> Vec<char> {
            let cells: Vec<char> = row.chars().collect();
            match cell {
                Some((start, width)) => cells.into_iter().skip(start).take(width).collect(),
                None => cells,
            }
        };
        let mut rows = Vec::new();
        let mut inside = false;
        for row in pane {
            let cells = cut(row);
            match cells.get(marker_at) {
                Some(&m) if m == marker && !inside => inside = true,
                Some('↳') if inside => {}
                _ if inside => break,
                _ => continue,
            }
            let payload: String = cells.iter().skip(lead).collect();
            rows.push(payload.trim_end().to_string());
        }
        while rows.last().is_some_and(String::is_empty) {
            rows.pop();
        }
        rows
    }

    /// One member of the painted-rows sweep, in its four modes: whenever the pair's painted
    /// payload rows are the same, the look-alike note reads whole in the pane; whenever a note
    /// is in the document, it reads whole in the pane. Returns how many modes it checked.
    fn painted_rows_member(
        name: &str,
        digits: u32,
        (old, new): (&str, &str),
        (cols, width): (u16, usize),
    ) -> usize {
        let normal = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut cases = 0;
        let start = 10_usize.pow(digits - 1);
        let patch = format!(
            "--- a/n.txt\n+++ b/n.txt\n@@ -{start},3 +{start},3 @@\n c\n-{old}\n+{new}\n d\n"
        );
        let gutter = (digits as usize).max(4);
        let mut app = ReviewApp::from_review(&parse(&patch).unwrap());
        for side in [false, true] {
            for wrap in [false, true] {
                if app.wrap_lines() != wrap {
                    app.handle(AppEvent::ToggleWrap);
                }
                if (app.layout() == LayoutMode::SideBySide) != side {
                    app.handle(AppEvent::ToggleLayout);
                }
                cases += 1;
                let what =
                    format!("{name}, {digits} digits, {cols} columns, side {side}, wrap {wrap}");
                let pane = painted_pane(&app, width, 200);
                let (doc, _) = diff_document(&app, &ThemeKind::Dark.palette(), width);
                let in_doc = doc.iter().any(|l| text(l).contains('\\'));
                let (old_rows, new_rows, readable) = if side {
                    let col = (width - 3) / 2;
                    let (marker_at, lead) = (gutter + 2, gutter + 4);
                    (
                        painted_payload(&pane, '-', marker_at, lead, Some((0, col))),
                        painted_payload(&pane, '+', marker_at, lead, Some((col + 3, col))),
                        side_text(&pane, false).contains(COCKPIT_ALIKE)
                            && side_text(&pane, true).contains(COCKPIT_ALIKE),
                    )
                } else {
                    let num = gutter.max(5);
                    let (marker_at, lead) = (1 + 2 * (num + 1), 1 + 2 * (num + 1) + 2);
                    (
                        painted_payload(&pane, '-', marker_at, lead, None),
                        painted_payload(&pane, '+', marker_at, lead, None),
                        normal(&pane.join(" ")).contains(COCKPIT_ALIKE),
                    )
                };
                if old_rows == new_rows {
                    assert!(
                        readable,
                        "{what}: the pair paints {old_rows:?} twice and no note: {pane:#?}"
                    );
                }
                if in_doc {
                    assert!(
                        readable,
                        "{what}: a note in the document is not whole in the pane: {pane:#?}"
                    );
                }
            }
        }
        cases
    }

    /// Lane TUI, TUI-04c: in every mode the cockpit has (inline and side by side, wrap off and on)
    /// and at every width, the look-alike decision is made on the payload rows as painted. Swept:
    /// panes of 40 to 50 columns and 60, 100 and 160; line numbers of 1, 5, 7, 9 and 10 digits;
    /// both layouts; wrap off and on; payloads of ASCII, two-cell characters, a combining
    /// sequence and a tab (against the spaces it is shown as); the change at the first, a middle
    /// and the last unit. Asserted on the painted pane: whenever the pair's painted payload rows
    /// are the same, the look-alike note is there; and whenever a note is in the document, it
    /// reads whole inside the pane (on both sides, side by side). Members named first: Astra's
    /// live cases, `界` against `国` with wrap on at one text cell (inline, ten digits, 41
    /// columns; side by side, seven digits, 42 and 44 columns), which painted `?` twice with no
    /// note. Each sweep cell names itself in its failure.
    #[test]
    fn the_look_alike_note_follows_the_painted_rows_in_every_mode() {
        let normal = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        let widths: Vec<u16> = (40..=50).chain([60, 100, 160]).collect();
        let panes: Vec<(u16, usize)> = widths.iter().map(|&c| (c, pane_width(c))).collect();
        let classes: [(&str, &str, &str); 4] = [
            ("ascii", "a", "b"),
            ("two-cell", "界", "国"),
            ("combining", "e\u{301}", "o\u{301}"),
            ("tab", "\t", "    "),
        ];
        let units = 6;
        let mut cases = 0;
        let width_of = |cols: u16| panes.iter().find(|(c, _)| *c == cols).unwrap().1;
        for (name, digits, cols) in [
            ("Astra inline 界/国", 10, 41),
            ("Astra side 界/国", 7, 42),
            ("Astra side 界/国", 7, 44),
        ] {
            cases += painted_rows_member(name, digits, ("界", "国"), (cols, width_of(cols)));
        }
        for &(cols, width) in &panes {
            for digits in [1_u32, 5, 7, 9, 10] {
                for (class, unit, changed) in classes {
                    for at in [0, units / 2, units - 1] {
                        let old = unit.repeat(units);
                        let new: String = (0..units)
                            .map(|i| if i == at { changed } else { unit })
                            .collect();
                        let lead = if class == "tab" { "x" } else { "" };
                        cases += painted_rows_member(
                            &format!("{class} at unit {at}"),
                            digits,
                            (&format!("{lead}{old}"), &format!("{lead}{new}")),
                            (cols, width),
                        );
                    }
                }
            }
        }
        assert_eq!(cases, 4 * (3 + panes.len() * 5 * 4 * 3));
        // Astra's members once more on the frame ratatui paints (wrap on).
        for (digits, cols, side) in [(10_u32, 41_u16, false), (7, 42, true), (7, 44, true)] {
            let start = 10_usize.pow(digits - 1);
            let patch = format!(
                "--- a/n.txt\n+++ b/n.txt\n@@ -{start},3 +{start},3 @@\n before\n-界\n+国\n after\n"
            );
            let mut app = ReviewApp::from_review(&parse(&patch).unwrap());
            app.handle(AppEvent::ToggleWrap);
            if side {
                app.handle(AppEvent::ToggleLayout);
            }
            let pane = pane_rows(&app, cols, 40);
            let readable = if side {
                side_text(&pane, false).contains(COCKPIT_ALIKE)
                    && side_text(&pane, true).contains(COCKPIT_ALIKE)
            } else {
                normal(&pane.join(" ")).contains(COCKPIT_ALIKE)
            };
            assert!(
                readable,
                "{digits} digits, {cols} columns, side {side}: {pane:#?}"
            );
        }
    }

    /// Register KI-299, closed by lane TUI-W rows 5 and 6: a character the terminal library paints
    /// in no cell (a combining mark with no base before it) is shown as its code point, so the
    /// removed `U+0301 X` and the added `U+0300 X` no longer both paint `X`: the rows show
    /// `\u{0301}X` and `\u{0300}X`, inline and side by side, wrap off and on (0.11.1 and 0.11.2
    /// showed `X` twice, with no note).
    #[test]
    fn a_mark_with_no_base_is_shown_as_its_code_point() {
        let patch = "--- a/n.txt\n+++ b/n.txt\n@@ -1,2 +1,2 @@\n c0\n-\u{301}X\n+\u{300}X\n";
        let mut app = ReviewApp::from_review(&parse(patch).unwrap());
        for side in [false, true] {
            for wrap in [false, true] {
                if app.wrap_lines() != wrap {
                    app.handle(AppEvent::ToggleWrap);
                }
                if (app.layout() == LayoutMode::SideBySide) != side {
                    app.handle(AppEvent::ToggleLayout);
                }
                let pane = pane_rows(&app, 100, 30);
                let what = format!("side {side}, wrap {wrap}: {pane:#?}");
                assert!(pane.iter().any(|r| r.contains("- \\u{0301}X")), "{what}");
                assert!(pane.iter().any(|r| r.contains("+ \\u{0300}X")), "{what}");
                assert!(
                    !pane.iter().any(|r| r.contains("\\ different bytes")),
                    "{what}"
                );
            }
        }
    }

    /// Lane TUI-W fix round, row 2 (the Claude reviewer's M1): an unwrapped inline row is cut to the
    /// cells it paints before its spans are made. Its member: (1) a line of a million U+0301 (each
    /// a code-point token) gives its spans at most a few dozen bytes, not the line's ten million;
    /// (2) the cut row paints what the uncut row painted, cell for cell, on lines of tokens,
    /// escapes, tabs, wide characters at the last cell and U+FF9E, at three widths and two gutters,
    /// for removed, added and context lines (no syntax highlighting: a highlighted language
    /// colours the words of the cut text, so a word the last cell cuts can lose its colour, by
    /// reading `paint::themed_spans`).
    #[test]
    fn an_unwrapped_inline_row_is_cut_to_its_cells_before_its_spans() {
        let palette = ThemeKind::Dark.palette();
        let marks = PatchLine {
            no_newline: false,
            lossy: false,
            kind: PatchLineKind::Added,
            old_line: None,
            new_line: Some(1),
            text: "\u{301}".repeat(1_000_000),
        };
        let options = RowOptions {
            fold: true,
            side: false,
            width: 100,
            wrap_lines: false,
            gutter: 4,
        };
        INLINE_SHOWN_PEAK.with(|peak| peak.set(0));
        let _ = inline_row(&marks, Language::Unsupported, &palette, options);
        let peak = INLINE_SHOWN_PEAK.with(std::cell::Cell::get);
        assert!(
            peak <= 2 * inline_text_cells(options),
            "the spans got {peak} bytes"
        );
        let texts = [
            "\u{301}\u{301}abc".to_string(),
            "x\u{1}y\u{202e}z\tw".to_string(),
            "界".repeat(60),
            format!("{}界界", "a".repeat(84)),
            format!("{}界界", "a".repeat(85)),
            "a\u{FF9E}".repeat(40),
            "\t".repeat(30),
            "\u{600}a".repeat(30),
            String::new(),
            "short".to_string(),
        ];
        for width in [40_usize, 99, 100] {
            for gutter in [4, 9] {
                let options = RowOptions {
                    width,
                    gutter,
                    ..options
                };
                for kind in [
                    PatchLineKind::Removed,
                    PatchLineKind::Added,
                    PatchLineKind::Context,
                ] {
                    for text in &texts {
                        let line = PatchLine {
                            kind,
                            old_line: Some(7),
                            new_line: Some(7),
                            text: text.clone(),
                            ..marks.clone()
                        };
                        let uncut = inline_row_chunk(
                            &line,
                            Language::Unsupported,
                            &palette,
                            options,
                            &expand_tabs(&row_text(text)),
                            (false, needs_escaping(text), false),
                        );
                        let cut = inline_row(&line, Language::Unsupported, &palette, options);
                        let draw = |row: Line<'static>| {
                            let area =
                                ratatui::layout::Rect::new(0, 0, u16::try_from(width).unwrap(), 1);
                            let mut buf = ratatui::buffer::Buffer::empty(area);
                            ratatui::widgets::Widget::render(
                                ratatui::widgets::Paragraph::new(vec![row]),
                                area,
                                &mut buf,
                            );
                            buf
                        };
                        assert_eq!(
                            draw(cut),
                            draw(uncut),
                            "{text:?} at {width}, gutter {gutter}"
                        );
                    }
                }
            }
        }
    }

    /// Lane TUI, TUI-04c: where no text cell is painted, wrap adds no rows: the changed line keeps
    /// one row and its note follows at once, inline (ten digits at 40 columns: the reviewer's
    /// `d10-k0`) and side by side (nine digits at 40). Before, the line wrapped into one row per
    /// cell, each painting nothing, and the note stood below a screen of empty rows.
    #[test]
    fn no_wrapped_rows_where_no_text_cell_is_painted() {
        let width = pane_width(40);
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
            let pane = painted_pane(&app, width, 200);
            assert!(
                !pane.iter().any(|row| row.contains('↳')),
                "side {side}: {pane:#?}"
            );
            let first = pane.iter().take(15).cloned().collect::<Vec<_>>().join(" ");
            let first = first.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(
                first.contains("\\ different bytes"),
                "side {side}: {pane:#?}"
            );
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
        assert_eq!(drawn_clip("hi", 5), "hi");
        assert_eq!(drawn_clip("hello world", 5), "hello");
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

    /// Lane TUI-W3: a review with every note a real document gives the cockpit: look-alike
    /// (a trailing blank, a tab against spaces), width (keycaps), the lossy and missing-newline
    /// flags (on one side, on both, on context, on a pair of equal texts), heavy pairs the test
    /// budgets make undecided or skipped, plain pairs, long lines for wrap, short and long context
    /// runs, and a second file whose nine-digit numbers move its notes' indent.
    fn every_note_review() -> ReviewApp {
        let mut src = String::new();
        let heavy = "\u{e9}".repeat(150);
        for (file, start) in [("notes.txt", 1_usize), ("far.txt", 123_456_789)] {
            let mut body: Vec<String> = Vec::new();
            for i in 0..12 {
                for j in 0..if i % 3 == 0 { 9 } else { 2 } {
                    body.push(format!(" c{i}_{j}"));
                }
                body.push(format!("-x{i} = 1 "));
                body.push(format!("+x{i} = 1"));
                body.push(format!("-\tt{i}"));
                body.push(format!("+    t{i}"));
                body.push(format!("-k{i} = 1\u{FE0F}\u{20E3}"));
                body.push(format!("+k{i} = 2\u{FE0F}\u{20E3}"));
                body.push(format!("-{heavy}h{i}"));
                body.push(format!("+{heavy}g{i}"));
                body.push(format!("-p{i} old"));
                body.push(format!("+p{i} new"));
                body.push(format!("-{}a{i}", "word ".repeat(40)));
                body.push(format!("+{}b{i}", "word ".repeat(40)));
            }
            body.push("-end".to_string());
            body.push("\\ No newline at end of file".to_string());
            body.push("+end".to_string());
            let old = body.iter().filter(|l| l.starts_with([' ', '-'])).count();
            let new = body.iter().filter(|l| l.starts_with([' ', '+'])).count();
            let _ = writeln!(
                src,
                "--- a/{file}\n+++ b/{file}\n@@ -{start},{old} +{start},{new} @@"
            );
            for line in body {
                let _ = writeln!(src, "{line}");
            }
        }
        let mut files = parse(&src).unwrap();
        for file in &mut files {
            for (k, line) in file.patch_twin.hunks[0].lines.iter_mut().enumerate() {
                if k % 17 == 3 || k % 23 == 5 {
                    line.lossy = true;
                }
            }
        }
        ReviewApp::from_review(&files)
    }

    /// One frame's document part: its rows, the document's rows, the first row's place, the
    /// footer.
    type WindowFrame = (Vec<Line<'static>>, usize, usize, Option<Footer>);

    /// The windows a frame walk draws.
    struct Sweep {
        budgets: &'static [Option<(usize, usize)>],
        widths: &'static [usize],
        heights: &'static [usize],
        deltas: &'static [usize],
        files: usize,
    }

    /// The frames of `app`, drawn in order, the stores of this thread emptied first: every
    /// budget, then every layout, wrap and fold setting, then every selected file, width,
    /// height and scroll position of `sweep`. With `before`, through the paths of commit
    /// `079836dd`.
    fn frame_walk(app: &ReviewApp, sweep: &Sweep, before: bool) -> Vec<(String, WindowFrame)> {
        let palette = ThemeKind::Dark.palette();
        let mut frames = Vec::new();
        judge::PATHS_OF_079836DD.with(|paths| paths.set(before));
        for &budgets in sweep.budgets {
            judge::clear_stores();
            set_test_budgets(budgets);
            let mut app = app.clone();
            for toggle in [
                None,
                Some(AppEvent::ToggleWrap),
                Some(AppEvent::ToggleLayout),
                Some(AppEvent::ToggleWrap),
                Some(AppEvent::ToggleFold),
                Some(AppEvent::ToggleWrap),
                Some(AppEvent::ToggleLayout),
                Some(AppEvent::ToggleWrap),
            ] {
                if let Some(event) = toggle {
                    app.handle(event);
                }
                app.handle(AppEvent::Top);
                for file in 0..sweep.files.min(app.file_count()) {
                    for &width in sweep.widths {
                        for &height in sweep.heights {
                            for &delta in sweep.deltas {
                                let w = diff_window(&app, &palette, width, delta, height);
                                frames.push((
                                    format!(
                                        "budgets {budgets:?}, {:?}, wrap {}, fold {}, file \
                                         {file}, width {width}, height {height}, delta {delta}",
                                        app.layout(),
                                        app.wrap_lines(),
                                        app.fold()
                                    ),
                                    (w.lines, w.total, w.offset, w.footer),
                                ));
                            }
                        }
                    }
                    app.handle(AppEvent::Next);
                }
            }
        }
        set_test_budgets(None);
        judge::PATHS_OF_079836DD.with(|paths| paths.set(false));
        frames
    }

    /// Every frame of [`frame_walk`] is the frame commit `079836dd` draws; the number of frames.
    fn assert_frames_of_079836dd(name: &str, app: &ReviewApp, sweep: &Sweep) -> usize {
        let (now, then) = (frame_walk(app, sweep, false), frame_walk(app, sweep, true));
        assert_eq!(now.len(), then.len(), "{name}");
        for ((label, now), (_, then)) in now.iter().zip(&then) {
            assert_eq!(
                now, then,
                "{name}: {label}: the frame is not the frame of 079836dd"
            );
        }
        now.len()
    }

    /// Lane TUI-W3 (the floor of the package): every frame is byte for byte the frame commit
    /// `079836dd` draws, its rows with their styles, the document's rows, the first row's place
    /// and the footer, for every note a real document gives, in both layouts, wrap and fold on
    /// and off, five widths, two heights, five scroll positions and both files, under the
    /// released budgets, a pair budget that makes the heavy pairs undecided and a frame budget
    /// that runs out part-way; and the whole screen through a sequence of keys. It cannot reach
    /// the table limit of commit `079836dd`, where a frame differs (the `CHANGELOG.md` bullet "The
    /// comparison-budget warning can clear sooner on a redraw").
    #[test]
    fn every_frame_is_the_frame_of_079836dd() {
        // One kept view, as the store of commit `c9feefa1` (Vesper's answer 1, section 3).
        let _one_view = judge::KeptLimitsFor::one_view();
        let app = every_note_review();
        let frames = assert_frames_of_079836dd(
            "every note",
            &app,
            &Sweep {
                budgets: &[None, Some((64, usize::MAX)), Some((usize::MAX, 3000))],
                widths: &[22, 30, 41, 66, 161],
                heights: &[3, 25],
                deltas: &[0, 1, 8, 55, 1000],
                files: 2,
            },
        );
        assert_eq!(frames, 3 * 8 * 2 * 5 * 2 * 5);
        let screens = |before: bool| {
            judge::PATHS_OF_079836DD.with(|paths| paths.set(before));
            judge::clear_stores();
            let mut app = app.clone();
            let mut out = Vec::new();
            for (cols, height) in [(80, 24), (41, 12), (161, 40)] {
                for event in [
                    AppEvent::FocusDiff,
                    AppEvent::ScrollDown,
                    AppEvent::ScrollDown,
                    AppEvent::ToggleWrap,
                    AppEvent::ScrollDown,
                    AppEvent::ToggleLayout,
                    AppEvent::ScrollDown,
                    AppEvent::ToggleWrap,
                    AppEvent::Next,
                    AppEvent::ScrollDown,
                    AppEvent::Bottom,
                    AppEvent::ToggleFold,
                    AppEvent::Top,
                    AppEvent::CycleTheme,
                    AppEvent::ToggleLayout,
                ] {
                    app.handle(event);
                    let mut terminal =
                        ratatui::Terminal::new(ratatui::backend::TestBackend::new(cols, height))
                            .unwrap();
                    terminal.draw(|f| crate::ui::render(f, &app)).unwrap();
                    out.push((event, terminal.backend().buffer().clone()));
                }
            }
            judge::PATHS_OF_079836DD.with(|paths| paths.set(false));
            out
        };
        let (now, then) = (screens(false), screens(true));
        assert_eq!(now.len(), then.len());
        for (k, (now, then)) in now.iter().zip(&then).enumerate() {
            assert_eq!(
                now, then,
                "screen {k}: the screen is not the screen of 079836dd"
            );
        }
    }

    /// Compare the frames of each patch read from the list named by `DDF_TUIW_CORPUS`
    /// under the released budgets. The 6,307 patches checked in this run produced
    /// 432,384 matching frames. A different corpus can reach the table limit of
    /// commit `079836dd`, where a frame can differ (see “The comparison-budget
    /// warning can clear sooner on a redraw” in `CHANGELOG.md`).
    #[test]
    #[ignore = "reads a corpus named by DDF_TUIW_CORPUS"]
    #[expect(clippy::disallowed_methods, reason = "test: the corpus list's path")]
    fn every_frame_is_the_frame_of_079836dd_on_a_corpus() {
        // One kept view, as the store of commit `c9feefa1` (Vesper's answer 1, section 3).
        let _one_view = judge::KeptLimitsFor::one_view();
        let Ok(corpus_list) = std::env::var("DDF_TUIW_CORPUS") else {
            return;
        };
        let root = std::path::Path::new(&corpus_list)
            .parent()
            .unwrap()
            .to_path_buf();
        let sweep = Sweep {
            budgets: &[None],
            widths: &[41, 100],
            heights: &[20],
            deltas: &[0, 7, 40],
            files: 2,
        };
        let (mut patches, mut frames) = (0_usize, 0_usize);
        for rel in std::fs::read_to_string(&corpus_list).unwrap().lines() {
            let Ok(bytes) = std::fs::read(root.join(rel)) else {
                continue;
            };
            let decoded = deep_diff_forge_patch::decode(&bytes);
            let Ok(files) = deep_diff_forge_patch::parse_decoded(
                &decoded,
                deep_diff_forge_patch::ParseOptions::default(),
            ) else {
                continue;
            };
            let app = ReviewApp::from_review(&files);
            frames += assert_frames_of_079836dd(rel, &app, &sweep);
            patches += 1;
        }
        println!("patches {patches}; frames {frames}; every frame the frame of 079836dd");
    }

    /// The review of [`a_revisit_differs_from_the_landed_frame_only_in_its_footer`]: a keycap pair
    /// and a pair whose difference the cut hides (a width note and a look-alike note, both kept),
    /// then forty pairs of different texts whose readings complete as "differ", with no note.
    fn revisit_review() -> ReviewApp {
        use std::fmt::Write as _;
        let mut patch = String::from("--- a/r.txt\n+++ b/r.txt\n@@ -1,42 +1,42 @@\n");
        patch.push_str("-k = 1\u{FE0F}\u{20E3}\n");
        let _ = writeln!(patch, "-\u{e9}{}A", "a".repeat(150));
        for i in 0..40 {
            let _ = writeln!(patch, "-\u{e9}line {i} old");
        }
        patch.push_str("+k = 2\u{FE0F}\u{20E3}\n");
        let _ = writeln!(patch, "+\u{e9}{}B", "a".repeat(150));
        for i in 0..40 {
            let _ = writeln!(patch, "+\u{e9}line {i} new");
        }
        ReviewApp::from_review(&parse(&patch).unwrap())
    }

    /// The pairs given only the released reading that a footer counts (none without one).
    fn base_only(footer: Option<&Footer>) -> usize {
        match footer {
            None => 0,
            Some(Footer::Rows(rows)) => {
                let text = rows.concat();
                let digits: String = text
                    .rsplit(": ")
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .filter(char::is_ascii_digit)
                    .collect();
                digits.parse().unwrap()
            }
            Some(Footer::Resize(_)) => panic!("the member's pane shows a footer"),
        }
    }

    /// The rows a frame's footer leaves of a pane of `height` rows.
    fn rows_left(height: usize, frame: &WindowFrame) -> usize {
        height
            - frame.3.as_ref().map_or(0, |footer| match footer {
                Footer::Rows(rows) => rows.len(),
                Footer::Resize(_) => height,
            })
    }

    /// Lane TUI-W4, Vesper's member 9: over a walk of views with returns (after another palette,
    /// width, wrap and layout, and after four other views), each frame of the tip under the
    /// released limits against the frame of the landed store (one view, as at `c9feefa1`), a frame
    /// budget that runs out part-way. In this walk, each first visit and each return to an evicted
    /// view is the landed frame byte for byte. On a return, the document is the same (its rows,
    /// total and first row's place) and every row both frames show is the row a fresh frame with no
    /// budget shows at that place in the document; where the footers differ, the tip's counts fewer
    /// pairs than the landed one, and the rows differ only by those the footer gave back. The
    /// fixture's cut pairs complete as "differ" (no note): a cut pair completing with a note is not
    /// in this member.
    #[test]
    fn a_revisit_differs_from_the_landed_frame_only_in_its_footer() {
        #[derive(Clone, Copy, PartialEq)]
        enum Then {
            Same,
            FooterOnly,
        }
        use Then::{FooterOnly, Same};
        let (dark, mid) = (ThemeKind::Dark.palette(), ThemeKind::Midnight.palette());
        let (wrap, layout) = (Some(AppEvent::ToggleWrap), Some(AppEvent::ToggleLayout));
        let steps = [
            (None, dark, 80, Same),
            (None, mid, 80, Same),
            (None, dark, 80, FooterOnly),
            (None, dark, 81, Same),
            (None, mid, 81, Same),
            (None, dark, 81, FooterOnly),
            (None, dark, 80, FooterOnly),
            (wrap, dark, 80, Same),
            (None, mid, 80, Same),
            (wrap, dark, 80, FooterOnly),
            (layout, dark, 80, Same),
            (None, mid, 80, Same),
            (layout, dark, 80, FooterOnly),
            (None, mid, 82, Same),
            (None, dark, 83, Same),
            (None, mid, 83, Same),
            (None, dark, 84, Same),
            (None, dark, 80, Same),
        ];
        let (height, deltas) = (12, [0, 9]);
        let walk = |budgets: Option<(usize, usize)>, fresh: bool| {
            judge::clear_stores();
            set_test_budgets(budgets);
            let mut app = revisit_review();
            let mut frames = Vec::new();
            for (event, palette, width, _) in steps {
                if let Some(event) = event {
                    app.handle(event);
                }
                for delta in deltas {
                    if fresh {
                        judge::clear_stores();
                    }
                    let w = diff_window(&app, &palette, width, delta, height);
                    frames.push((w.lines, w.total, w.offset, w.footer));
                }
            }
            set_test_budgets(None);
            frames
        };
        let budget = Some((usize::MAX, 2500));
        let reference = walk(None, true);
        let then = {
            let _one_view = judge::KeptLimitsFor::one_view();
            walk(budget, false)
        };
        let now = walk(budget, false);
        let mut fewer = 0;
        for (k, (((now, then), reference), step)) in now
            .iter()
            .zip(&then)
            .zip(&reference)
            .zip(steps.iter().flat_map(|step| [step, step]))
            .enumerate()
        {
            if step.3 == Same || base_only(now.3.as_ref()) == base_only(then.3.as_ref()) {
                assert_eq!(now, then, "frame {k}: the frame is not the landed store's");
                continue;
            }
            assert_eq!(
                (now.1, now.2, then.1, then.2),
                (reference.1, reference.2, reference.1, reference.2),
                "frame {k}: the document or its first row's place moved"
            );
            for (name, frame) in [("tip", now), ("landed", then)] {
                assert_eq!(
                    frame.0[..],
                    reference.0[..frame.0.len()],
                    "frame {k}, {name}: a row is not the document's row at its place"
                );
            }
            assert!(
                base_only(now.3.as_ref()) < base_only(then.3.as_ref()),
                "frame {k}: the revisit counts more pairs than the landed frame"
            );
            assert_eq!(
                (now.0.len(), then.0.len()),
                (rows_left(height, now), rows_left(height, then)),
                "frame {k}: the rows are not those the footer leaves"
            );
            fewer += 1;
        }
        assert!(
            fewer > 0,
            "no return counted fewer pairs than the landed frame: the member compares nothing"
        );
    }

    /// The review of [`three_skipped_pairs_complete_on_a_return_as_a_fresh_frame`]: a keycap pair
    /// and a pair of dots whose difference only the CJK reading cuts (a width note and a
    /// look-alike note, completed on a cold frame), forty pairs whose readings complete as
    /// "differ", then three pairs a cold frame leaves to the released reading: dots again (a fresh
    /// frame finds them alike), a keycap pair (width undecided) and a pair that differs.
    fn skipped_review() -> ReviewApp {
        use std::fmt::Write as _;
        let dots = "\u{b7}".repeat(36);
        let mut patch = String::from("--- a/s.txt\n+++ b/s.txt\n@@ -1,45 +1,45 @@\n");
        patch.push_str("-k = 1\u{FE0F}\u{20E3}\n");
        let _ = writeln!(patch, "-{dots}X");
        for i in 0..40 {
            let _ = writeln!(patch, "-\u{e9}line {i} old");
        }
        let _ = writeln!(patch, "-{dots}P");
        patch.push_str("-k = 3\u{FE0F}\u{20E3}\n-\u{e9}p\n");
        patch.push_str("+k = 2\u{FE0F}\u{20E3}\n");
        let _ = writeln!(patch, "+{dots}Y");
        for i in 0..40 {
            let _ = writeln!(patch, "+\u{e9}line {i} new");
        }
        let _ = writeln!(patch, "+{dots}Q");
        patch.push_str("+k = 4\u{FE0F}\u{20E3}\n+\u{e9}q\n");
        ReviewApp::from_review(&parse(&patch).unwrap())
    }

    /// A row's text, without its styles.
    fn plain_row(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    /// Lane TUI-W4, Vesper's answer 3, C: three pairs a cold frame left to the released reading
    /// (a fresh full-budget frame finds them alike, width undecided and different) complete on a
    /// return to the view after another, because the earlier pairs' kept answers spend nothing.
    /// The cold frame is the landed store's (one view), whose own return is cold again. On the
    /// return, every row of the cold frame stays as it was; the look-alike note and the width
    /// note appear at their pairs' places, as the fresh frame draws them; the pair that differs
    /// adds no row; the footer goes, as the fresh frame has none; each window shows the
    /// document's rows at its place. After four other views the return is the cold frame again.
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one fixture, its oracle and the exact row delta read together"
    )]
    fn three_skipped_pairs_complete_on_a_return_as_a_fresh_frame() {
        let app = skipped_review();
        let (dark, mid, mono) = (
            ThemeKind::Dark.palette(),
            ThemeKind::Midnight.palette(),
            ThemeKind::Mono.palette(),
        );
        let width = 75;
        let whole = |palette: &Palette, width: usize| {
            let w = diff_window(&app, palette, width, 0, 100_000);
            (w.lines, w.total, w.offset, w.footer)
        };
        judge::clear_stores();
        set_test_budgets(None);
        let fresh = whole(&dark, width);
        // The smallest frame budget at which a cold frame leaves exactly the last three pairs.
        let cold_at = |frame: usize| {
            judge::clear_stores();
            set_test_budgets(Some((usize::MAX, frame)));
            whole(&dark, width)
        };
        let (mut low, mut high) = (0_usize, 1 << 20);
        while low < high {
            let middle = low.midpoint(high);
            if base_only(cold_at(middle).3.as_ref()) <= 3 {
                high = middle;
            } else {
                low = middle + 1;
            }
        }
        let budget = Some((usize::MAX, low));
        let cold = cold_at(low);
        assert_eq!(
            (fresh.3.is_none(), base_only(cold.3.as_ref())),
            (true, 3),
            "the fixture: the cold frame does not leave exactly the three last pairs"
        );
        let landed = {
            let _one_view = judge::KeptLimitsFor::one_view();
            judge::clear_stores();
            set_test_budgets(budget);
            let first = whole(&dark, width);
            whole(&mid, width);
            (first, whole(&dark, width))
        };
        assert_eq!(landed.0, cold, "the cold frame is not the landed store's");
        assert_eq!(
            landed.1, cold,
            "the landed store's return is not its cold frame"
        );
        judge::clear_stores();
        set_test_budgets(budget);
        assert_eq!(
            whole(&dark, width),
            cold,
            "a first visit is not the cold frame"
        );
        whole(&mid, width);
        let back = whole(&dark, width);
        let windows: Vec<WindowFrame> = [0, 20, 50]
            .into_iter()
            .map(|delta| {
                let w = diff_window(&app, &dark, width, delta, 12);
                (w.lines, w.total, w.offset, w.footer)
            })
            .collect();
        // The exact delta: the fresh frame is the cold one with one block of note rows after the
        // look-alike pair's added row and one after the width pair's.
        let after = |needle: &str| {
            cold.0
                .iter()
                .position(|line| plain_row(line).contains(needle))
                .map_or(usize::MAX, |at| at + 1)
        };
        let (a, w) = (after("\u{b7}Q"), after("k = 4"));
        let found = |from: usize, row: usize| {
            fresh
                .0
                .get(from..)
                .and_then(|rest| rest.iter().position(|line| Some(line) == cold.0.get(row)))
                .unwrap_or(usize::MAX)
        };
        let alike_rows = if a < w && w < cold.0.len() {
            found(a, a)
        } else {
            usize::MAX
        };
        let width_rows = found(w.saturating_add(alike_rows), w);
        assert!(
            alike_rows > 0
                && alike_rows < usize::MAX
                && width_rows > 0
                && width_rows < usize::MAX
                && fresh.0.len() == cold.0.len() + alike_rows + width_rows
                && fresh.1 == cold.1 + alike_rows + width_rows,
            "the fixture: the fresh frame is not the cold one with two blocks of note rows"
        );
        let alike_notes = &fresh.0[a..a + alike_rows];
        let width_notes = &fresh.0[w + alike_rows..w + alike_rows + width_rows];
        let words = |rows: &[Line<'_>]| rows.iter().map(plain_row).collect::<String>();
        assert!(
            words(alike_notes).contains("different") && words(width_notes).contains("undecided"),
            "the fixture: the note blocks are not the look-alike and width notes"
        );
        let mut expected: Vec<Line<'static>> = cold.0[..a].to_vec();
        expected.extend_from_slice(alike_notes);
        expected.extend_from_slice(&cold.0[a..w]);
        expected.extend_from_slice(width_notes);
        expected.extend_from_slice(&cold.0[w..]);
        assert_eq!(
            expected, fresh.0,
            "the fixture: the fresh frame is not the cold frame with the two notes"
        );
        assert_eq!(
            back.0.get(..a),
            Some(&cold.0[..a]),
            "the return changed a row the cold frame completed"
        );
        assert_eq!(
            back.0.get(a..a + alike_rows),
            Some(alike_notes),
            "the look-alike note did not appear at its pair as the fresh frame draws it"
        );
        assert_eq!(
            back.0.get(a + alike_rows..w + alike_rows),
            Some(&cold.0[a..w]),
            "the return changed a row between the two notes"
        );
        assert_eq!(
            back.0.get(w + alike_rows..w + alike_rows + width_rows),
            Some(width_notes),
            "the width note did not appear at its pair as the fresh frame draws it"
        );
        assert_eq!(
            back.0.get(w + alike_rows + width_rows..),
            Some(&cold.0[w..]),
            "the pair that differs gained a row, or a later row changed"
        );
        assert_eq!(back, fresh, "the return is not the fresh full-budget frame");
        for (k, window) in windows.iter().enumerate() {
            assert_eq!(
                (window.1, window.3.is_none()),
                (back.1, true),
                "window {k}: not the return's document"
            );
            assert_eq!(
                back.0.get(window.2..window.2 + window.0.len()),
                Some(&window.0[..]),
                "window {k}: a row is not the document's row at its place"
            );
            assert_eq!(
                window.0.len(),
                12.min(back.1 - window.2),
                "window {k}: rows missing"
            );
        }
        // Four other views drop the view: its return is cold again.
        for (palette, other) in [
            (&mid, width),
            (&mono, width),
            (&dark, width + 1),
            (&dark, width + 2),
        ] {
            whole(palette, other);
        }
        let evicted = whole(&dark, width);
        set_test_budgets(None);
        assert_eq!(
            evicted, cold,
            "a return after four other views is not the cold frame"
        );
    }

    /// The pairs of `app` whose texts differ, in document order: each removed line with the
    /// added line it pairs with, as both layouts pair them.
    fn pairs_of(app: &ReviewApp) -> Vec<(&PatchLine, &PatchLine)> {
        app.content()
            .iter()
            .flat_map(|file| &file.patch_twin.hunks)
            .flat_map(|hunk| pair_hunk(&hunk.lines))
            .filter_map(|pair| match pair {
                (Some(old), Some(new))
                    if old.kind == PatchLineKind::Removed && old.text != new.text =>
                {
                    Some((old, new))
                }
                _ => None,
            })
            .collect()
    }

    /// The answers one view keeps after a frame, in the order of [`pairs_of`].
    type Answers = Vec<Option<judge::Verdict>>;

    /// The frame's document of `app` at `width`, as [`diff_window`] makes it.
    fn document_at(app: &ReviewApp, width: usize) -> judge::Document {
        judge::Document {
            id: app.document_id(),
            width,
            side: app.layout() == LayoutMode::SideBySide,
            wrap: app.wrap_lines(),
        }
    }

    /// The answers the view of `palette` at `width` keeps for the pairs of `app`.
    fn answers(app: &ReviewApp, palette: &Palette, width: usize) -> Answers {
        let document = document_at(app, width);
        pairs_of(app)
            .into_iter()
            .map(|pair| judge::kept_answer(document, *palette, pair))
            .collect()
    }

    /// The memo's geometry key for the pairs of `app`'s first file at `width`, as the frame's
    /// rows make their mode.
    fn memo_key_at(app: &ReviewApp, width: usize) -> (bool, usize, usize, usize, bool) {
        let options = RowOptions {
            fold: app.fold(),
            side: app.layout() == LayoutMode::SideBySide,
            width,
            wrap_lines: app.wrap_lines(),
            gutter: gutter_width(&app.content()[0]),
        };
        judge::memo_key(if options.side {
            Mode::Side(options.col(), options.wrap_lines)
        } else {
            Mode::Inline(options)
        })
    }

    /// Whether `row` is a row of a `\` note: inline, the note's indent and then its text in the
    /// note style; side by side, a cell in the note style on each side of the divider.
    fn is_note_row(row: &Line<'_>, palette: &Palette) -> bool {
        let note = note_style(palette);
        match &row.spans[..] {
            [indent, text] => {
                indent.style == Style::default()
                    && indent.content.bytes().all(|byte| byte == b' ')
                    && text.style == note
            }
            [left, divider, right] => {
                left.style == note
                    && right.style == note
                    && divider.content == " │ "
                    && divider.style == Style::default().fg(palette.border)
            }
            _ => false,
        }
    }

    /// A frame's rows from the document's first row by coordinate: its source rows (every row
    /// that is not a note row), and after each the note rows drawn below it before the next
    /// source row. Where the frame ends before its document does, the last source row and its
    /// note rows are left out, as the frame may have cut them.
    fn by_coordinate(
        frame: &WindowFrame,
        palette: &Palette,
    ) -> (Vec<Line<'static>>, Vec<Vec<Line<'static>>>) {
        assert!(
            frame.2 == 0 && frame.0.len() <= frame.1,
            "the frame does not start at the document's first row"
        );
        let (mut rows, mut notes) = (Vec::new(), Vec::<Vec<Line<'static>>>::new());
        for row in &frame.0 {
            if is_note_row(row, palette) {
                notes
                    .last_mut()
                    .expect("a note row before the first source row")
                    .push(row.clone());
            } else {
                rows.push(row.clone());
                notes.push(Vec::new());
            }
        }
        if frame.0.len() < frame.1 {
            rows.pop();
            notes.pop();
        }
        (rows, notes)
    }

    /// The reference of one view (Vesper's answer 5): the fresh full-budget frame and the floor,
    /// the frame whose added readings all stop at once (frame budget 0), with the answers their
    /// view keeps. They have the same source rows; their note rows differ only after a pair whose
    /// note needs the added readings, which `owner` names at that coordinate (an index of
    /// [`pairs_of`]). Where a document is longer than the frames, the coordinates both frames
    /// show whole are kept, and `cut` says so.
    struct Oracle {
        cut: bool,
        frame: WindowFrame,
        fresh: Answers,
        rows: Vec<Line<'static>>,
        fresh_notes: Vec<Vec<Line<'static>>>,
        floor_notes: Vec<Vec<Line<'static>>>,
        owner: Vec<Option<usize>>,
    }

    /// The [`Oracle`] of the view of `palette` at `width`; the stores are emptied before each
    /// frame and after the last, and the test budgets are cleared.
    fn oracle(app: &ReviewApp, palette: &Palette, width: usize) -> Oracle {
        let judged = |budgets: Option<(usize, usize)>| {
            judge::clear_stores();
            set_test_budgets(budgets);
            let w = diff_window(app, palette, width, 0, 100_000);
            let answers = answers(app, palette, width);
            judge::clear_stores();
            set_test_budgets(None);
            ((w.lines, w.total, w.offset, w.footer), answers)
        };
        let (fresh_frame, fresh) = judged(None);
        let (floor_frame, floor) = judged(Some((usize::MAX, 0)));
        assert!(
            fresh_frame.3.is_none(),
            "the oracle: the fresh frame did not complete every pair"
        );
        let cut = fresh_frame.0.len() < fresh_frame.1 || floor_frame.0.len() < floor_frame.1;
        let (mut rows, mut fresh_notes) = by_coordinate(&fresh_frame, palette);
        let (floor_rows, mut floor_notes) = by_coordinate(&floor_frame, palette);
        let shown = rows.len().min(floor_rows.len());
        assert!(
            (cut || rows.len() == floor_rows.len()) && rows[..shown] == floor_rows[..shown],
            "the oracle: the floor's source rows are not the fresh frame's"
        );
        rows.truncate(shown);
        fresh_notes.truncate(shown);
        floor_notes.truncate(shown);
        let mut noted = Vec::new();
        for (k, (fresh, floor)) in fresh.iter().zip(&floor).enumerate() {
            assert!(
                floor.is_none() || floor == fresh,
                "the oracle, pair {k}: the floor's answer is not the fresh one"
            );
            if floor.is_none() && fresh.is_none_or(|verdict| verdict.note().is_some()) {
                noted.push(k);
            }
        }
        let mut noted = noted.into_iter();
        let mut owner = Vec::new();
        for (c, (fresh, floor)) in fresh_notes.iter().zip(&floor_notes).enumerate() {
            owner.push((fresh != floor).then(|| {
                assert!(
                    fresh.len() > floor.len() && fresh.starts_with(floor),
                    "the oracle, after source row {c}: the floor's note rows do not begin the fresh ones"
                );
                noted
                    .next()
                    .expect("the oracle: note rows the fresh frame adds and no pair's note")
            }));
        }
        assert!(
            cut || noted.next().is_none(),
            "the oracle: a pair's note that the fresh frame does not add"
        );
        Oracle {
            cut,
            frame: fresh_frame,
            fresh,
            rows,
            fresh_notes,
            floor_notes,
            owner,
        }
    }

    /// Vesper's answer 5, section 1, for one frame of the oracle's view from the document's
    /// first row and the answers its view keeps right after it, over the coordinates both show
    /// whole. Every source row is the fresh frame's at its coordinate; every
    /// answer kept is the fresh judgement of its pair; after a pair the frame completed, the note
    /// rows are the fresh frame's; after a pair the frame did not complete, the floor's (either,
    /// for a pair whose fresh answer is not kept: a contextual result); every other note row is
    /// the fresh frame's.
    fn assert_by_pair_and_coordinate(
        label: &str,
        (frame, answers): (&WindowFrame, &Answers),
        oracle: &Oracle,
        palette: &Palette,
    ) {
        let (rows, notes) = by_coordinate(frame, palette);
        let shown = rows.len().min(oracle.rows.len());
        assert!(
            (oracle.cut || frame.0.len() < frame.1 || rows.len() == oracle.rows.len())
                && rows[..shown] == oracle.rows[..shown],
            "{label}: a source row is not the fresh frame's row at its coordinate"
        );
        assert_eq!(answers.len(), oracle.fresh.len(), "{label}: the pairs");
        for (k, (now, fresh)) in answers.iter().zip(&oracle.fresh).enumerate() {
            assert!(
                now.is_none() || now == fresh,
                "{label}, pair {k}: a completed pair's verdict is not the fresh judgement"
            );
        }
        for (c, (now, owner)) in notes.iter().zip(&oracle.owner).take(shown).enumerate() {
            let (fresh, floor) = (&oracle.fresh_notes[c], &oracle.floor_notes[c]);
            let allowed = match *owner {
                Some(k) if answers[k].is_none() && oracle.fresh[k].is_none() => {
                    now == fresh || now == floor
                }
                Some(k) if answers[k].is_none() => now == floor,
                _ => now == fresh,
            };
            assert!(
                allowed,
                "{label}, after source row {c}: a note row is not the fresh judgement's for its pair's state"
            );
        }
    }

    /// What [`first_visits_after_returns`] found at one frame budget.
    #[derive(Default)]
    struct FirstVisits {
        /// The two builds completed different pairs on a first visit whose memo key is shared.
        differ: bool,
        /// A trusted note of the landed control is absent on the tip, its pair counted.
        counted: bool,
        /// The first visits compared byte for byte.
        identical: usize,
    }

    /// Vesper's answer 5, section 2, at frame budget `budget`, on `skipped_review` with frames at
    /// height 100,000. Side by side and inline, three histories end in a first visit with Dark: the
    /// returns (Dark, Midnight, Mono, Dark, Midnight, Mono, Dark at width 81), then width 82; the
    /// same returns, then width 83; no return (Midnight, Mono, Dark at width 81), then width 82.
    /// Each history runs once with the released limits (the tip) and once with the landed one-view
    /// control. Before the first visit, its view is not kept, and it is not the width-81 view; the
    /// memo key is shared only side by side at width 82. Each first visit counts every pair it did
    /// not complete, exactly, and holds [`assert_by_pair_and_coordinate`]. The two builds' first
    /// visits are byte-identical where they completed the same pairs, and always where the memo key
    /// is not shared or no view was returned to.
    #[expect(
        clippy::too_many_lines,
        reason = "one history, its proofs and every clause read together"
    )]
    fn first_visits_after_returns(budget: usize) -> FirstVisits {
        let (dark, mid, mono) = (
            ThemeKind::Dark.palette(),
            ThemeKind::Midnight.palette(),
            ThemeKind::Mono.palette(),
        );
        let returns = [
            (dark, 81),
            (mid, 81),
            (mono, 81),
            (dark, 81),
            (mid, 81),
            (mono, 81),
            (dark, 81),
        ];
        let no_return = [(mid, 81), (mono, 81), (dark, 81)];
        let mut app = skipped_review();
        let pairs = pairs_of(&app).len();
        let mut found = FirstVisits::default();
        for side in [false, true] {
            if side {
                app.handle(AppEvent::ToggleLayout);
            }
            assert_eq!(
                app.layout() == LayoutMode::SideBySide,
                side,
                "the fixture: the layout"
            );
            for (walk, last) in [(&returns[..], 82), (&returns[..], 83), (&no_return[..], 82)] {
                let label = format!(
                    "budget {budget}, side {side}, {} visits at width 81, then width {last}",
                    walk.len()
                );
                let oracle = oracle(&app, &dark, last);
                assert!(
                    pairs == 45 && !oracle.cut && oracle.fresh.iter().all(Option::is_some),
                    "{label}: the fixture: a pair the fresh frame does not keep"
                );
                let run = |one_view: bool| {
                    let _limits = one_view.then(judge::KeptLimitsFor::one_view);
                    judge::clear_stores();
                    set_test_budgets(Some((usize::MAX, budget)));
                    for (palette, width) in walk {
                        let _ = diff_window(&app, palette, *width, 0, 100_000);
                    }
                    let before = judge::kept_views();
                    let w = diff_window(&app, &dark, last, 0, 100_000);
                    set_test_budgets(None);
                    let answers = answers(&app, &dark, last);
                    ((w.lines, w.total, w.offset, w.footer), answers, before)
                };
                let (landed, now) = (run(true), run(false));
                let (other, first) = (document_at(&app, 81), document_at(&app, last));
                let shares = memo_key_at(&app, 81) == memo_key_at(&app, last);
                assert_eq!(
                    shares,
                    side && last == 82,
                    "{label}: the fixture: which views share the memo's key"
                );
                for (name, run) in [("tip", &now), ("landed", &landed)] {
                    assert!(
                        other != first && run.2.iter().all(|(document, _)| *document != first),
                        "{label}, {name}: before the first visit its view is kept, or it is the width-81 view"
                    );
                }
                for (name, run) in [("tip", &now), ("landed", &landed)] {
                    let kept = run.1.iter().filter(|answer| answer.is_some()).count();
                    assert_eq!(
                        (base_only(run.0.3.as_ref()), run.0.3.is_none()),
                        (pairs - kept, kept == pairs),
                        "{label}, {name}: every pair not completed by this frame is counted exactly once"
                    );
                    assert_by_pair_and_coordinate(
                        &format!("{label}, {name}"),
                        (&run.0, &run.1),
                        &oracle,
                        &dark,
                    );
                }
                let completed =
                    |answers: &Answers| answers.iter().map(Option::is_some).collect::<Vec<bool>>();
                let same = completed(&now.1) == completed(&landed.1);
                if shares && walk.len() == returns.len() {
                    if same {
                        assert!(
                            now.0 == landed.0,
                            "{label}: two first visits that complete the same pairs are not byte-identical"
                        );
                        found.identical += 1;
                    }
                    found.differ |= !same;
                    let (tip_notes, landed_notes) = (
                        by_coordinate(&now.0, &dark).1,
                        by_coordinate(&landed.0, &dark).1,
                    );
                    found.counted |= oracle.owner.iter().enumerate().any(|(c, owner)| {
                        owner.is_some_and(|k| {
                            landed.1[k].is_some()
                                && now.1[k].is_none()
                                && landed_notes[c] == oracle.fresh_notes[c]
                                && tip_notes[c] != landed_notes[c]
                        })
                    });
                } else {
                    assert!(
                        same && now.0 == landed.0,
                        "{label}: a first visit the memo cannot carry returns into is not the landed frame byte for byte"
                    );
                    found.identical += 1;
                }
            }
        }
        found
    }

    /// Lane TUI-W4, Vesper's answer 5, section 2: [`first_visits_after_returns`] at frame budget
    /// 3,000, where the fixture is not vacuous: a pair only the landed control completes carries
    /// a trusted note there that the tip does not show, the pair counted in its warning.
    #[test]
    fn a_first_visit_after_returns_keeps_the_restated_condition() {
        let found = first_visits_after_returns(3000);
        set_test_budgets(None);
        assert!(
            found.differ && found.counted,
            "the fixture: at budget 3,000 expected different completed sets and a pair with a trusted note on the one-view control left unfinished on the tip"
        );
        assert_eq!(
            found.identical, 5,
            "the first visits compared byte for byte"
        );
    }

    /// Lane TUI-W4, Vesper's answer 5, section 2: [`first_visits_after_returns`] at every frame
    /// budget from 100 to 5,950 in steps of 50. Some budget completes different pairs at width
    /// 82; every clause holds at every budget. Run it in release: `cargo test --release -p
    /// deep-diff-forge-tui --lib -- --ignored --exact
    /// diffview::tests::a_first_visit_after_returns_keeps_the_restated_condition_at_every_budget
    /// --nocapture`.
    #[test]
    #[ignore = "a sweep of 118 frame budgets: run it in release"]
    fn a_first_visit_after_returns_keeps_the_restated_condition_at_every_budget() {
        let (mut differ, mut counted, mut identical) = (0_usize, 0_usize, 0_usize);
        for budget in (100..=5950).step_by(50) {
            let found = first_visits_after_returns(budget);
            differ += usize::from(found.differ);
            counted += usize::from(found.counted);
            identical += found.identical;
        }
        set_test_budgets(None);
        println!(
            "budgets 118, side-by-side width 82 after returns: completed sets differ at {differ} budgets, the tip leaves a pair with a one-view note unfinished at {counted} budgets, byte-identical first visits across all histories {identical}"
        );
        assert!(
            differ > 0,
            "no budget completes different pairs at width 82"
        );
    }

    /// One sampled window: the scroll position and height it was requested with, its frame, and
    /// the answers the view keeps right after it.
    type Sample = ((usize, usize), WindowFrame, Answers);

    /// One visit consists of a frame requested at height 100,000 followed by the sampled windows.
    type Visit = (WindowFrame, Vec<Sample>);

    /// Request up to 100,000 rows at offset zero, then sample each height and scroll position. Read
    /// the answers the view keeps right after that frame, before the windows, and right after
    /// each window.
    fn visit(
        app: &ReviewApp,
        palette: &Palette,
        width: usize,
        (heights, deltas): (&[usize], &[usize]),
    ) -> (Visit, Answers) {
        let frame = |delta: usize, height: usize| {
            let w = diff_window(app, palette, width, delta, height);
            (w.lines, w.total, w.offset, w.footer)
        };
        let whole = frame(0, 100_000);
        let kept = answers(app, palette, width);
        let windows = heights
            .iter()
            .flat_map(|&height| deltas.iter().map(move |&delta| (delta, height)))
            .map(|(delta, height)| {
                let window = frame(delta, height);
                ((delta, height), window, answers(app, palette, width))
            })
            .collect();
        ((whole, windows), kept)
    }

    /// Visit Dark, Midnight, Mono and Dark with the same geometry. A memo lookup requires the same
    /// palette, and storing a result under a different palette replaces the memo.
    fn returns_within_four_views(
        app: &ReviewApp,
        width: usize,
        windows: (&[usize], &[usize]),
    ) -> Vec<(Visit, Answers)> {
        [
            ThemeKind::Dark,
            ThemeKind::Midnight,
            ThemeKind::Mono,
            ThemeKind::Dark,
        ]
        .map(ThemeKind::palette)
        .iter()
        .map(|palette| visit(app, palette, width, windows))
        .collect()
    }

    /// Whether `rows` holds `part` in order (each row of `part` matched to a later row).
    fn holds_in_order(rows: &[Line<'_>], part: &[Line<'_>]) -> bool {
        let mut rest = rows.iter();
        part.iter().all(|row| rest.any(|other| other == row))
    }

    /// The notes one coordinate of a [`composed`] document may show after its source row, each
    /// with the pairs it adds to the footer's count.
    type Choices<'o> = Vec<(&'o [Line<'static>], usize)>;

    /// Vesper's answer 7, item 2: the document of the oracle's view for `answers`, the answers the
    /// view keeps right after a frame, composed by coordinate and pair ownership from the fresh and
    /// floor frames of the [`Oracle`], never from the frame under test. Each coordinate is the
    /// fresh frame's source row, then the note rows of its pair's state, as
    /// [`assert_by_pair_and_coordinate`] allows them: the fresh frame's after a kept pair or where
    /// no pair owns the coordinate; the floor's after a pair whose fresh answer is kept and that
    /// the view does not keep, a pair the footer counts; and either after a pair whose fresh answer
    /// is not kept (a contextual result) and that the view does not keep, the floor's counted.
    /// Returns the pairs the footer counts whatever is chosen, and each coordinate's choices.
    fn composed<'o>(
        label: &str,
        oracle: &'o Oracle,
        answers: &Answers,
    ) -> (usize, Vec<Choices<'o>>) {
        assert!(
            !oracle.cut,
            "{label}: the oracle does not show the whole document"
        );
        assert_eq!(answers.len(), oracle.fresh.len(), "{label}: the pairs");
        for (k, (now, fresh)) in answers.iter().zip(&oracle.fresh).enumerate() {
            assert!(
                now.is_none() || now == fresh,
                "{label}, pair {k}: a completed pair's verdict is not the fresh judgement"
            );
        }
        let counted = answers
            .iter()
            .zip(&oracle.fresh)
            .filter(|(now, fresh)| now.is_none() && fresh.is_some())
            .count();
        let choices = oracle
            .owner
            .iter()
            .enumerate()
            .map(|(c, owner)| {
                let (fresh, floor) = (&oracle.fresh_notes[c][..], &oracle.floor_notes[c][..]);
                match *owner {
                    Some(k) if answers[k].is_none() && oracle.fresh[k].is_none() => {
                        vec![(fresh, 0), (floor, 1)]
                    }
                    Some(k) if answers[k].is_none() => vec![(floor, 0)],
                    _ => vec![(fresh, 0)],
                }
            })
            .collect();
        (counted, choices)
    }

    /// Vesper's answer 7, item 2: the window of `sample`, requested at a scroll position and a
    /// height, is the [`composed`] document for the answers its view keeps right after it. It is
    /// at the offset requested; its footer is the composed document's footer (`footer_for` of its
    /// count at the window's width and height), so it shows the rows its pane leaves under that
    /// footer; each of its rows is the composed row at its coordinate, note bytes and styles
    /// included; its total is the composed document's; and its footer counts the composed
    /// document's pairs. Where a coordinate leaves a choice, one choice at each owning coordinate
    /// must hold all of it; no row is searched for. Returns whether any coordinate left a choice.
    fn assert_at_its_offset(label: &str, sample: &Sample, oracle: &Oracle, width: usize) -> bool {
        let ((delta, height), window, answers) = sample;
        let (rows, total, offset) = (&window.0, window.1, window.2);
        assert_eq!(
            offset,
            (*delta).min(total.saturating_sub(1)),
            "{label}: the window is not at the offset it was requested at"
        );
        let left = match &window.3 {
            None => *height,
            Some(Footer::Rows(footer)) => height - footer.len(),
            Some(Footer::Resize(_)) => 0,
        };
        assert_eq!(
            rows.len(),
            left.min(total - offset),
            "{label}: the window does not show the rows its pane leaves"
        );
        let (counted, choices) = composed(label, oracle, answers);
        let end = offset + rows.len();
        let agrees = |start: usize, part: &[Line<'static>]| {
            part.iter().enumerate().all(|(i, row)| {
                !(offset..end).contains(&(start + i)) || rows[start + i - offset] == *row
            })
        };
        // Each state: the composed rows so far and the pairs the footer counts with the choices
        // made so far.
        let mut states = std::collections::BTreeSet::from([(0_usize, counted)]);
        for (c, at) in choices.iter().enumerate() {
            let source = std::slice::from_ref(&oracle.rows[c]);
            let mut next = std::collections::BTreeSet::new();
            for &(row, count) in &states {
                if !agrees(row, source) {
                    continue;
                }
                for &(notes, adds) in at {
                    if agrees(row + 1, notes) {
                        next.insert((row + 1 + notes.len(), count + adds));
                    }
                }
            }
            states = next;
            assert!(
                !states.is_empty(),
                "{label}: a window row is not the composed document's row at its offset (coordinate {c})"
            );
        }
        let counts: Vec<usize> = states
            .into_iter()
            .filter_map(|(row, count)| (row == total).then_some(count))
            .collect();
        assert!(
            !counts.is_empty(),
            "{label}: the window's total is not the composed document's"
        );
        assert!(
            counts.iter().any(|&count| window.3
                == (count > 0).then(|| footer_for(
                    count.min(judge::SKIPPED_SHOWN_AT_MOST),
                    width,
                    *height
                ))),
            "{label}: the footer is not the composed document's footer"
        );
        let shown = base_only(window.3.as_ref());
        assert!(
            counts.iter().any(|&count| {
                count.min(judge::SKIPPED_SHOWN_AT_MOST) == shown
                    && (count > 0) == window.3.is_some()
            }),
            "{label}: the footer does not count the composed document's pairs"
        );
        choices.iter().any(|at| at.len() > 1)
    }

    /// What [`assert_a_return_keeps_its_rules`] found for one return.
    #[derive(Default)]
    struct ReturnChecked {
        /// The return's displayed count is lower than its first visit's.
        gained: bool,
        /// Sampled windows whose total had grown, each checked at its offset.
        grown: usize,
        /// Of those, the windows whose composed document left a choice at some coordinate.
        with_choice: usize,
    }

    /// Compare the sampled return with the initial and fresh-reference visits. Match source rows
    /// and completed note rows by document/pair identity and coordinate; ordered-subsequence
    /// checks additionally constrain screen order but do not establish identity. Without an
    /// initial footer require equal visits. Otherwise require the initial frame's completed rows
    /// at their original coordinates, permit only fresh-oracle notes for newly completed pairs,
    /// and require a nonincreasing exact displayed count. Check a sampled window with the
    /// return's total as an exact slice of that return; if a later sampled draw has grown the
    /// document total, check it at its exact offset against an independently composed
    /// fresh/floor oracle for its post-window answer state. Ordered-subsequence checks may
    /// additionally constrain order but do not establish either coordinate identity or window
    /// placement. The separate three-pair test is the focused placement member; this member also
    /// enforces coordinate identity over its corpus.
    fn assert_a_return_keeps_its_rules(
        label: &str,
        (cold, back): (&(Visit, Answers), &(Visit, Answers)),
        oracle: &Oracle,
        palette: &Palette,
        width: usize,
    ) -> ReturnChecked {
        let (((cold_whole, _), cold_kept), ((whole, windows), back_kept)) = (cold, back);
        let mut checked = ReturnChecked::default();
        if cold_whole.3.is_none() {
            assert_eq!(
                back, cold,
                "{label}: a return to a complete view is not its frame"
            );
            return checked;
        }
        assert_by_pair_and_coordinate(
            &format!("{label}, the first visit"),
            (cold_whole, cold_kept),
            oracle,
            palette,
        );
        assert_by_pair_and_coordinate(
            &format!("{label}, the return"),
            (whole, back_kept),
            oracle,
            palette,
        );
        for (k, (then, now)) in cold_kept.iter().zip(back_kept).enumerate() {
            assert!(
                then.is_none() || now == then,
                "{label}, pair {k}: a pair the first visit completed is not completed as it was on the return"
            );
        }
        let fresh = &oracle.frame;
        assert!(
            holds_in_order(&whole.0, &cold_whole.0) && whole.1 >= cold_whole.1,
            "{label}: a row of the cold frame changed or disappeared on the return"
        );
        assert!(
            holds_in_order(&fresh.0, &whole.0),
            "{label}: the return drew a row the fresh full-budget frame does not draw"
        );
        assert!(
            base_only(whole.3.as_ref()) <= base_only(cold_whole.3.as_ref()),
            "{label}: the return counted more pairs than its cold frame"
        );
        for (k, sample) in windows.iter().enumerate() {
            let window = &sample.1;
            if window.1 == whole.1 {
                assert_eq!(
                    whole.0.get(window.2..window.2 + window.0.len()),
                    Some(&window.0[..]),
                    "{label}, window {k}: a row is not the document's row at its place"
                );
            } else {
                assert!(
                    window.1 > whole.1 && holds_in_order(&fresh.0, &window.0),
                    "{label}, window {k}: a row the fresh full-budget frame does not draw"
                );
                checked.grown += 1;
                checked.with_choice += usize::from(assert_at_its_offset(
                    &format!("{label}, window {k}"),
                    sample,
                    oracle,
                    width,
                ));
            }
        }
        checked.gained = base_only(whole.3.as_ref()) < base_only(cold_whole.3.as_ref());
        checked
    }

    /// Lane TUI-W4, Vesper's answer 3, B: the floor's review, budgets and drawing path, visited
    /// within the kept answers' reach (A, B, C, A: three palettes of one width and layout, for two
    /// widths and three combinations of layout and wrap). The first visits are the landed store's
    /// frames (one view) byte for byte, and the landed store's return to A is its first visit; the
    /// tip's return keeps the rules of [`assert_a_return_keeps_its_rules`], at least one return
    /// reduces the displayed count, and ten sampled windows have a grown total (lane TUI-W5:
    /// checked at its offset by [`assert_at_its_offset`], none of them with a choice at an owning
    /// coordinate).
    #[test]
    fn a_return_within_four_views_keeps_the_landed_first_visits() {
        let windows: (&[usize], &[usize]) = (&[3, 25], &[0, 1, 8, 55, 1000]);
        let dark = ThemeKind::Dark.palette();
        let (mut gained, mut grown, mut with_choice) = (0, 0, 0);
        for budgets in [None, Some((64, usize::MAX)), Some((usize::MAX, 3000))] {
            let mut app = every_note_review();
            for toggle in [
                None,
                Some(AppEvent::ToggleLayout),
                Some(AppEvent::ToggleWrap),
            ] {
                if let Some(event) = toggle {
                    app.handle(event);
                }
                for width in [30, 66] {
                    let label = format!(
                        "budgets {budgets:?}, {:?}, wrap {}, width {width}",
                        app.layout(),
                        app.wrap_lines()
                    );
                    let oracle = oracle(&app, &dark, width);
                    set_test_budgets(budgets);
                    let landed = {
                        let _one_view = judge::KeptLimitsFor::one_view();
                        returns_within_four_views(&app, width, windows)
                    };
                    judge::clear_stores();
                    let now = returns_within_four_views(&app, width, windows);
                    for (k, (now, landed)) in now.iter().zip(&landed).take(3).enumerate() {
                        assert_eq!(
                            now, landed,
                            "{label}, visit {k}: a first visit is not the landed store's frame"
                        );
                    }
                    assert_eq!(
                        landed[3], landed[0],
                        "{label}: the landed store's return to A is not its first visit"
                    );
                    let checked = assert_a_return_keeps_its_rules(
                        &label,
                        (&now[0], &now[3]),
                        &oracle,
                        &dark,
                        width,
                    );
                    gained += usize::from(checked.gained);
                    grown += checked.grown;
                    with_choice += checked.with_choice;
                }
            }
        }
        set_test_budgets(None);
        assert!(
            gained > 0,
            "no return within four views reduced the displayed count"
        );
        assert_eq!(
            grown, 10,
            "the sampled windows with a grown total checked at their offset"
        );
        assert_eq!(
            with_choice, 0,
            "the sampled windows with a grown total and a choice at an owning coordinate"
        );
    }

    /// Lane TUI-W5 fix round (ruling 1, Part A; Vesper's report 1, row M1; the Claude reviewer's
    /// report 1, row 1): a review whose first and last pairs are each 600,000 `\u{1}` characters
    /// long, over the released pair budget, so that neither pair's fresh judgement is kept (a
    /// contextual result), with 30 context rows and then 64 keycap pairs between them.
    fn two_pairs_over_the_pair_budget_review() -> ReviewApp {
        let heavy = "\u{1}".repeat(600_000);
        let mut body = vec![
            " z0".to_string(),
            format!("-a{heavy}"),
            format!("+b{heavy}"),
        ];
        body.extend((0..30).map(|i| format!(" y{i}")));
        for i in 0..64 {
            body.push(format!(" c{i}"));
            body.push(format!("-k{i} = 1\u{FE0F}\u{20E3}"));
            body.push(format!("+k{i} = 2\u{FE0F}\u{20E3}"));
        }
        body.extend([
            " z1".to_string(),
            format!("-c{heavy}"),
            format!("+d{heavy}"),
        ]);
        body.push(" z2".to_string());
        let old = body.iter().filter(|l| l.starts_with([' ', '-'])).count();
        let new = body.iter().filter(|l| l.starts_with([' ', '+'])).count();
        let mut src = format!("--- a/f.txt\n+++ b/f.txt\n@@ -1,{old} +1,{new} @@\n");
        for line in body {
            let _ = writeln!(src, "{line}");
        }
        ReviewApp::from_review(&parse(&src).unwrap())
    }

    /// The test budgets of the members of [`two_pairs_over_the_pair_budget_review`], by reading
    /// `FrameJudge::decide`: a pair budget of 1,000 that the first heavy pair's admitted cost
    /// passes, so that in every frame it is undecided for its budget and spends only its base
    /// reading (its two texts, 1,200,002 bytes); and a frame budget that leaves 1,000 after that
    /// base reading, so that the keycap pairs complete a few at a time over the frames and the last
    /// heavy pair is skipped in a frame that spent its budget before it.
    const OVER_THE_PAIR_BUDGET: (usize, usize) = (1000, 1_200_002 + 1000);

    /// The return of [`two_pairs_over_the_pair_budget_review`] at width 100, drawn by
    /// [`returns_within_four_views`] under [`OVER_THE_PAIR_BUDGET`] with heights 25 and 4,000 at
    /// scroll positions 0 and 1,000, with the view's [`Oracle`]; the return keeps the rules of
    /// [`assert_a_return_keeps_its_rules`] with four sampled windows whose total grew. Also returns
    /// the sampled window requested at position 0 with height 4,000, the coordinate the first heavy
    /// pair owns, and the window row after that coordinate's source row. Vesper's report 1, row
    /// M1, item 1: that window's total grew past its return's, it shows the whole document, and
    /// the pair's fresh answer and the answer the view keeps right after the window are both
    /// `None`, so the owning coordinate has two choices.
    fn over_the_pair_budget() -> (Oracle, Sample, usize, usize) {
        let app = two_pairs_over_the_pair_budget_review();
        let (dark, width) = (ThemeKind::Dark.palette(), 100);
        let oracle = oracle(&app, &dark, width);
        let contextual: Vec<usize> = (0..oracle.owner.len())
            .filter(|&c| oracle.owner[c].is_some_and(|k| oracle.fresh[k].is_none()))
            .collect();
        assert_eq!(
            contextual.len(),
            2,
            "the review's coordinates owned by a pair whose fresh answer is not kept"
        );
        let c = contextual[0];
        set_test_budgets(Some(OVER_THE_PAIR_BUDGET));
        let now = returns_within_four_views(&app, width, (&[25, 4000], &[0, 1000]));
        set_test_budgets(None);
        let checked = assert_a_return_keeps_its_rules(
            "over the pair budget",
            (&now[0], &now[3]),
            &oracle,
            &dark,
            width,
        );
        assert_eq!(
            checked.grown, 4,
            "the sampled windows with a grown total checked at their offset"
        );
        let ((whole, windows), _) = &now[3];
        let sample = windows
            .iter()
            .find(|sample| sample.0 == (0, 4000))
            .unwrap()
            .clone();
        let window = &sample.1;
        assert!(
            window.1 > whole.1 && window.2 == 0 && window.0.len() == window.1,
            "the window requested at 0 with height 4,000 has no grown total or does not show the whole document"
        );
        let k = oracle.owner[c].unwrap();
        assert!(
            oracle.fresh[k].is_none() && sample.2[k].is_none(),
            "the owning pair's fresh answer or the answer kept after the window is not None"
        );
        let (_, choices) = composed("over the pair budget", &oracle, &sample.2);
        assert_eq!(
            choices[c].len(),
            2,
            "the choices at the coordinate the first heavy pair owns"
        );
        let source: Vec<usize> = (0..window.0.len())
            .filter(|&r| window.0[r] == oracle.rows[c])
            .collect();
        assert_eq!(
            source.len(),
            1,
            "the window rows that are the owning coordinate's source row"
        );
        (oracle, sample, c, source[0] + 1)
    }

    /// For a sample at offset 0 that shows its whole document: `sample` with the `drawn` note rows
    /// at window row `at` replaced by `notes`, its total changed by the difference, and its footer
    /// `footer_for` of the count its footer shows plus `counted`, at width 100 and the sample's
    /// height; the window of a document that differs only in those note rows.
    fn with_notes(
        sample: &Sample,
        at: usize,
        drawn: usize,
        notes: &[Line<'static>],
        counted: usize,
    ) -> Sample {
        let ((_, height), (rows, total, offset, footer), answers) = sample;
        let mut rows = rows.clone();
        rows.splice(at..at + drawn, notes.iter().cloned());
        let count = base_only(footer.as_ref()) + counted;
        let footer =
            (count > 0).then(|| footer_for(count.min(judge::SKIPPED_SHOWN_AT_MOST), 100, *height));
        (
            sample.0,
            (rows, total - drawn + notes.len(), *offset, footer),
            answers.clone(),
        )
    }

    /// Vesper's report 1, row M1, item 2: at the owning coordinate of
    /// [`over_the_pair_budget`]'s window, the product draws the fresh frame's note rows and the
    /// window passes [`assert_at_its_offset`] with a choice; a test-side clone that replaces only
    /// that coordinate's note rows with the floor frame's, its footer counting one pair more,
    /// passes it too, with a choice.
    #[test]
    fn a_grown_window_shows_either_form_of_a_contextual_pair_at_its_owning_coordinate() {
        let (oracle, sample, c, at) = over_the_pair_budget();
        let (fresh, floor) = (&oracle.fresh_notes[c], &oracle.floor_notes[c]);
        assert_ne!(fresh, floor, "the two forms at the owning coordinate");
        assert_eq!(
            sample.1.0.get(at..at + fresh.len()),
            Some(&fresh[..]),
            "the product does not draw the fresh frame's note rows at the owning coordinate"
        );
        assert!(
            assert_at_its_offset(
                "over the pair budget, the product's window",
                &sample,
                &oracle,
                100
            ),
            "the product's window left no choice"
        );
        let floor_form = with_notes(&sample, at, fresh.len(), floor, 1);
        assert!(
            assert_at_its_offset(
                "over the pair budget, the floor's form",
                &floor_form,
                &oracle,
                100
            ),
            "the floor's form left no choice"
        );
    }

    /// The Claude reviewer's report 1, row 1, refusing member: the product's window with the
    /// fresh frame's note rows at the owning coordinate under the footer of the floor's form.
    #[test]
    #[should_panic(
        expected = "over the pair budget, mixed: the footer is not the composed document's footer"
    )]
    fn a_grown_window_refuses_the_fresh_form_under_the_floor_forms_footer() {
        let (oracle, sample, c, at) = over_the_pair_budget();
        let (fresh, floor) = (&oracle.fresh_notes[c], &oracle.floor_notes[c]);
        let mut mixed = sample.clone();
        mixed.1.3 = with_notes(&sample, at, fresh.len(), floor, 1).1.3;
        assert_at_its_offset("over the pair budget, mixed", &mixed, &oracle, 100);
    }

    /// The Claude reviewer's report 1, row 1, refusing member: the product's window with the
    /// owning coordinate's source row and the first of its note rows changing places.
    #[test]
    #[should_panic(
        expected = "over the pair budget, swapped: a window row is not the composed document's row at its offset"
    )]
    fn a_grown_window_refuses_a_note_row_drawn_before_its_source_row() {
        let (oracle, mut swapped, _, at) = over_the_pair_budget();
        swapped.1.0.swap(at - 1, at);
        assert_at_its_offset("over the pair budget, swapped", &swapped, &oracle, 100);
    }

    /// For each readable patch accepted by the parser from `DDF_TUIW_CORPUS`, sample the three
    /// palettes and return at width 100 inline with test budgets `(usize::MAX, 3000)`. Compare the
    /// first visits with the one-view control, require its return to equal its first visit, and
    /// apply `assert_a_return_keeps_its_rules` to the four-view return. At least one return must
    /// reduce the displayed count. Run it in release: `DDF_TUIW_CORPUS=… cargo test --release -p
    /// deep-diff-forge-tui --lib -- --ignored --exact
    /// diffview::tests::a_return_within_four_views_keeps_the_landed_first_visits_on_a_corpus
    /// --nocapture`.
    #[test]
    #[ignore = "reads a corpus named by DDF_TUIW_CORPUS"]
    #[expect(clippy::disallowed_methods, reason = "test: the corpus list's path")]
    fn a_return_within_four_views_keeps_the_landed_first_visits_on_a_corpus() {
        let Ok(corpus_list) = std::env::var("DDF_TUIW_CORPUS") else {
            return;
        };
        let root = std::path::Path::new(&corpus_list)
            .parent()
            .unwrap()
            .to_path_buf();
        let windows: (&[usize], &[usize]) = (&[20], &[0, 40]);
        let (dark, width) = (ThemeKind::Dark.palette(), 100);
        let (mut patches, mut gained, mut cut) = (0_usize, 0_usize, 0_usize);
        let (mut grown, mut with_choice) = (0_usize, 0_usize);
        for rel in std::fs::read_to_string(&corpus_list).unwrap().lines() {
            let Ok(bytes) = std::fs::read(root.join(rel)) else {
                continue;
            };
            let decoded = deep_diff_forge_patch::decode(&bytes);
            let Ok(files) = deep_diff_forge_patch::parse_decoded(
                &decoded,
                deep_diff_forge_patch::ParseOptions::default(),
            ) else {
                continue;
            };
            let app = ReviewApp::from_review(&files);
            let oracle = oracle(&app, &dark, width);
            cut += usize::from(oracle.cut);
            set_test_budgets(Some((usize::MAX, 3000)));
            let landed = {
                let _one_view = judge::KeptLimitsFor::one_view();
                returns_within_four_views(&app, width, windows)
            };
            judge::clear_stores();
            let now = returns_within_four_views(&app, width, windows);
            set_test_budgets(None);
            for (k, (now, landed)) in now.iter().zip(&landed).take(3).enumerate() {
                assert_eq!(
                    now, landed,
                    "{rel}, visit {k}: a first visit is not the landed store's frame"
                );
            }
            assert_eq!(
                landed[3], landed[0],
                "{rel}: the landed store's return to A is not its first visit"
            );
            let checked =
                assert_a_return_keeps_its_rules(rel, (&now[0], &now[3]), &oracle, &dark, width);
            gained += usize::from(checked.gained);
            grown += checked.grown;
            with_choice += checked.with_choice;
            patches += 1;
        }
        println!(
            "patches {patches}, returns with a lower displayed count {gained}, patches with a truncated fresh or floor frame {cut}, sampled windows with a grown total checked at their offset {grown}, of them with a choice at an owning coordinate {with_choice}"
        );
        assert!(
            gained > 0,
            "no return within four views reduced the displayed count"
        );
    }

    /// Lane TUI-W3 row 1: the note rows of every note text, in every window, are the rows of
    /// commit `079836dd`, and so is the count of rows after them: inline and on each side and
    /// both, two number widths in one frame (a layout made for one indent is not taken for the
    /// other's), at every pane width from 1 to 130 cells.
    #[test]
    fn note_rows_are_the_rows_of_079836dd() {
        let palette = ThemeKind::Dark.palette();
        let texts = [
            LOSSY,
            NO_NEWLINE,
            judge::COCKPIT_ALIKE,
            judge::UNDECIDED_WIDTH,
            judge::UNDECIDED_GEOMETRY,
            judge::UNDECIDED_BUDGET,
        ];
        let windows = [
            0..0,
            0..1,
            0..3,
            1..2,
            2..5,
            3..40,
            7..9,
            30..31,
            0..usize::MAX,
        ];
        for width in 1..=130 {
            for gutter in [4, 6, 12] {
                for window in windows.clone() {
                    let run = |before: bool| {
                        judge::PATHS_OF_079836DD.with(|paths| paths.set(before));
                        let mut rows = Rows::new(window.clone(), false);
                        for (k, &text) in texts.iter().enumerate() {
                            let options = RowOptions {
                                fold: true,
                                side: false,
                                width,
                                wrap_lines: false,
                                gutter: [gutter, 9][k % 2],
                            };
                            let next = texts.get(k + 1).copied();
                            inline_note_rows(
                                &mut rows,
                                std::iter::once(text).chain(next),
                                &palette,
                                options,
                            );
                            side_note_rows(
                                &mut rows,
                                vec![
                                    (Some(text), None),
                                    (None, Some(text)),
                                    (Some(text), Some(text)),
                                    (Some(text), next),
                                ],
                                &palette,
                                options.col(),
                            );
                        }
                        judge::PATHS_OF_079836DD.with(|paths| paths.set(false));
                        (rows.lines, rows.next)
                    };
                    assert_eq!(
                        run(false),
                        run(true),
                        "width {width}, gutter {gutter}, window {window:?}: the note rows are \
                         not the rows of 079836dd"
                    );
                }
            }
        }
    }

    /// Lane TUI-W3 row 1 (KI-428): a frame lays each note once for its indent and cells, though
    /// every pair of the document carries it; before, each frame wrapped every note again.
    #[test]
    fn a_frame_lays_each_note_once() {
        let mut src = String::from("--- a/k.txt\n+++ b/k.txt\n@@ -1,200 +1,200 @@\n");
        for i in 0..200 {
            let _ = writeln!(src, "-k{i:03} = 1\u{FE0F}\u{20E3}");
            let _ = writeln!(src, "+k{i:03} = 2\u{FE0F}\u{20E3}");
        }
        let mut app = ReviewApp::from_review(&parse(&src).unwrap());
        let palette = ThemeKind::Dark.palette();
        for layout in ["inline", "side by side"] {
            judge::clear_stores();
            NOTES_LAID.with(|laid| laid.set(0));
            let w = diff_window(&app, &palette, 100, 120, 10);
            let notes = w
                .lines
                .iter()
                .filter(|row| text(row).contains("look-alike judgement undecided"))
                .count();
            assert!(notes > 0, "{layout}: the window holds no width note");
            assert_eq!(
                NOTES_LAID.with(std::cell::Cell::get),
                1,
                "{layout}: a note was laid more than once in one frame"
            );
            app.handle(AppEvent::ToggleLayout);
        }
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
